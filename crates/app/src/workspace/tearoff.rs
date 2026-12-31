//! A pane in its own GPUI window (#31). The workspace keeps owning the live terminal and all of
//! its status; this module only removes its leaf from the tab while the second window renders the
//! same `TerminalView` entity, then puts that leaf back when the window closes.

use std::borrow::Cow;
use std::collections::HashMap;

use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, ClickEvent, Context, Entity, FocusHandle, Pixels,
    Point, Render, SharedString, StyleRefinement, WeakEntity, Window, WindowHandle, WindowOptions,
    div, point, prelude::*, px, size,
};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::layout::{self, PaneId, TabKey, Tabs};
use trunkr_core::tearoff::{
    DragEnd, Origin, PANE_WINDOW_MIN, origin, pane_window_bounds, should_tear_off, window_title,
};
use trunkr_core::tree::Node;
use trunkr_ui::{Button, OverlayHost, Size, chrome, cut_text, hsla, stepping_in, ui_font};

use super::Workspace;
use super::card::{cut_line, header_button, header_icon, header_name, header_named, name_and_hint};
use super::failover::bar;
use super::ssh_exit::{EndedLook, render_ssh_ended, with_ended_keys};
use crate::config::AppConfig;
use crate::icons::{self, PaneMark};
use crate::window_chrome;

/// What a tab says while its every pane is in a window of its own (#1187).
pub(super) const ALL_OUT: &str = "This tab's pane is in its own window";
/// [`ALL_OUT`] for more than one: Show brings all their windows to the front, Bring back docks all.
pub(super) const ALL_OUT_MANY: &str = "This tab's panes are in their own windows";

/// A drag of a pane or a tab from its first move through the frame after its release.
pub(super) struct HeaderDrag {
    of: InHand,
    shift: bool,
    taken: bool,
    at: Point<Pixels>,
}

/// What is dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InHand {
    Pane(PaneId),
    Tab(TabKey),
}

/// The panes living in their own OS window. Their live terminals stay in `Workspace::panes`.
#[derive(Default)]
pub(super) struct Detached {
    pub(super) panes: HashMap<PaneId, DetachedPane>,
    /// The same panes in the order they left, for their sidebar rows and final redock.
    order: Vec<PaneId>,
    /// Where the last run's windows stood, until they are back (`own_windows`).
    pub(super) back: Vec<serde_json::Value>,
    /// The saved session names such windows, if only that there are none any more.
    pub(super) saved: bool,
}

/// A pane outside every tab tree. Its `TerminalView` remains in `Workspace::panes`.
pub(super) struct DetachedPane {
    pub(super) tab: TabKey,
    pub(super) leaf: Node,
    pub(super) origin: Origin,
    pub(super) window: WindowHandle<PaneWindow>,
    /// Where it stands, as the next start takes it.
    pub(super) place: Option<serde_json::Value>,
}

/// Root view of a torn-off pane's window.
pub(super) struct PaneWindow {
    pub(super) workspace: WeakEntity<Workspace>,
    pub(super) pane: PaneId,
    /// The pane's view now: a restart (an SSH reconnect, an account switch) makes a new one.
    terminal: Entity<crate::pane::TerminalView>,
    /// What the overlay says while its ssh has ended.
    ended: Option<EndedLook>,
    /// The pane's name, as the title bar last showed it.
    name: SharedString,
    /// Where the pane came from, for the window's title.
    origin: Origin,
    overlay: Entity<OverlayHost>,
    /// Past the first frame, which `open_window` draws inside the workspace's own update: from
    /// then on the title bar reads the workspace for what it shows of its pane.
    ready: bool,
}

/// What a torn-off pane's title bar shows of its pane, read from the workspace as it draws.
pub(super) struct DetachedHeader {
    kind: PaneMark,
    name: SharedString,
    /// What it says after the name.
    notes: Option<gpui::Div>,
    /// The state's mark, which never goes.
    mark: Option<AnyElement>,
    /// The lines under the terminal: its agent asks, or is at its limit.
    under: Vec<AnyElement>,
}

struct PaneWindowInit {
    terminal: Entity<crate::pane::TerminalView>,
    ended: Option<EndedLook>,
    name: SharedString,
    origin: Origin,
    root_focus: FocusHandle,
}

impl PaneWindow {
    fn new(
        workspace: WeakEntity<Workspace>,
        pane: PaneId,
        init: PaneWindowInit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let overlay = OverlayHost::install(window, cx);
        // The pane's header is the title bar (`render_header`): a menu opens below it.
        overlay.update(cx, |host, _| {
            host.set_root_focus(init.root_focus);
            host.set_title_bar(window_chrome::TITLE_BAR_HEIGHT);
        });
        let close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = close.update(cx, |workspace, cx| workspace.redock_detached(pane, cx));
            true
        });
        if let Some(workspace) = workspace.upgrade() {
            cx.observe_in(&workspace, window, Self::follow).detach();
        }
        cx.observe_window_bounds(window, |this, window, cx| {
            // A minimised one says nothing of where it stood.
            if window.is_window_active() {
                this.note_place(window, cx);
            }
        })
        .detach();
        cx.defer_in(window, |this, window, cx| {
            this.ready = true;
            this.note_place(window, cx);
            cx.notify();
        });
        Self {
            workspace,
            pane,
            terminal: init.terminal,
            ended: init.ended,
            name: init.name,
            origin: init.origin,
            overlay,
            ready: false,
        }
    }

    /// The workspace changed: a pane that started again has a new view, which takes the keys
    /// here, and an SSH pane that ended says why. Taken here, never in `render`: `open_window`
    /// draws the first frame inside the workspace's own update, where reading it panics.
    fn follow(
        &mut self,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane;
        let ws = workspace.read(cx);
        let Some(view) = ws.panes.get(&pane).map(|p| p.view.clone()) else { return };
        let ended = ws.ssh_ended_look(pane);
        // The title bar shows the pane's name, hint and state, which change with the workspace.
        if view == self.terminal && ended == self.ended {
            cx.notify();
            return;
        }
        self.ended = ended;
        if view != self.terminal {
            let focus = view.read(cx).focus_handle().clone();
            self.overlay.update(cx, |host, _| host.set_root_focus(focus.clone()));
            window.focus(&focus, cx);
            self.terminal = view;
            workspace.update(cx, |ws, cx| ws.bind_pane_events(pane, window, cx));
        }
        cx.notify();
    }
}

impl Render for PaneWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let pane = self.pane;
        let mut shared = self
            .workspace
            .upgrade()
            .filter(|_| self.ready)
            .and_then(|ws| ws.update(cx, |ws, cx| ws.detached_header(pane, &t, cx)));
        if let Some(header) = &shared {
            self.name = header.name.clone();
        }
        // The taskbar and Alt+Tab show it too.
        window.set_window_title(&window_title(&self.name, Some(&self.origin)));
        let ws = || self.workspace.clone();
        let under = shared.as_mut().map(|header| std::mem::take(&mut header.under));
        let header = self.render_header(shared, &t, window, cx);
        let screen = with_ended_keys(div(), self.ended.as_ref(), pane, ws());
        let keys = self.terminal.read(cx).focus_handle().clone();
        let ended = self.ended.clone();
        let ended = ended.map(|look| render_ssh_ended(look, pane, keys, ws(), &t, cx));
        // Out here the window is the frame (`body.pane-window`): the pane fills it, with no card,
        // line or corner of its own.
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.ground))
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .child(header)
            .child(
                screen
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .bg(hsla(t.bg))
                    .child(self.terminal.clone().cached(StyleRefinement::default().size_full()))
                    .children(ended),
            )
            .children(under.into_iter().flatten());
        let close = self.workspace.clone();
        trunkr_ui::window_root(content, &self.overlay)
            // The way back to Graphite (#815) works here as in the main window.
            .capture_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                if super::apply::is_way_back(e) {
                    if let Some(ws) = this.workspace.upgrade() {
                        ws.update(cx, |ws, cx| ws.way_back(cx));
                    }
                    cx.stop_propagation();
                }
            }))
            .children(window_chrome::frame(window, &t, Some("Back to the tab"), move |_, cx| {
                let _ = close.update(cx, |ws, cx| ws.redock_detached(pane, cx));
                true
            }))
            .into_any_element()
    }
}

impl PaneWindow {
    /// The pane's header as the window's title bar: `[icon] Name … hint … ● ⋯`, with the window's
    /// own buttons after them, which maximize and close. It moves the window by all but ⋯, the mark
    /// and a hint. ⋯ always shows: beside the window's buttons it is one more of them.
    fn render_header(
        &self,
        shared: Option<DetachedHeader>,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let frame = crate::theme::frame(cx);
        let (pane, workspace) = (self.pane, self.workspace.clone());
        let (kind, notes, mark) = match shared {
            Some(h) => (h.kind, h.notes, h.mark),
            None => (PaneMark::Icon(icons::SHELL), None, None),
        };
        let row = header_icon(kind, t).child(header_name(pane).child(cut_line(self.name.clone())));
        let named = header_named(pane, self.name.clone(), row, workspace.clone());
        let (name, notes) = name_and_hint(named, notes);
        let more = header_button(("more", pane), icons::MORE, "Menu", &frame, t)
            .debug_selector(|| "tearoff-more".into())
            .occlude()
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Right))
            .on_click(move |event: &ClickEvent, window, cx| {
                let at = event.position();
                let _ = workspace.update(cx, |ws, cx| ws.open_header_menu(pane, at, window, cx));
            });
        window_chrome::drag_bar(t, window_chrome::TITLE_BAR_HEIGHT, 10.0, window)
            .gap(px(6.0))
            .text_size(px(frame.font))
            .text_color(hsla(t.text))
            // The icon and the name move the window themselves (#965): in a narrow one they are
            // what is left to grab.
            .child(window_chrome::moves_window(name.debug_selector(|| "tearoff-name".into())))
            .child(notes)
            // The state's mark and ⋯ never give way.
            .children(mark)
            .child(more)
    }
}

impl Workspace {
    /// What pane `pane`'s window shows in its title bar of the pane's own header.
    fn detached_header(
        &self,
        pane: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<DetachedHeader> {
        self.panes.get(&pane)?;
        let frame = crate::theme::frame(cx);
        Some(DetachedHeader {
            kind: self.pane_mark(pane, cx),
            name: self.pane_label(pane, cx),
            notes: self.header_notes(pane, t, cx),
            mark: self.render_mark(pane, &frame, t, cx),
            under: {
                let line = self.limit_bar(pane, t, cx).or_else(|| self.come_back_bar(pane, t, cx));
                let taken = self.taken_bar(pane, t, cx);
                self.asks_bar(pane, t).into_iter().chain(taken).chain(line).collect()
            },
        })
    }

    /// The line in pane `pane`'s own window while its question is up, whose card is in the main
    /// window: Show brings that one to the front and answers nothing.
    fn asks_bar(&self, pane: PaneId, t: &ChromeTheme) -> Option<AnyElement> {
        self.question_of(pane)?;
        let main = self.main_window;
        let show = Button::new(("asks-show", pane), "Show").size(Size::Compact).on_press(
            move |_, _, cx: &mut App| {
                let _ = main.update(cx, |_, window, _| window.activate_window());
            },
        );
        let line = cut_text(("asks-line", pane), "Asks in the main window");
        let line = bar(t)
            .debug_selector(|| "tearoff-asks".into())
            .text_color(hsla(t.text))
            .child(line.flex_1())
            .child(div().flex_none().debug_selector(|| "tearoff-asks-show".into()).child(show));
        Some(line.into_any_element())
    }

    /// Makes `pane` the active one, unless it is out in its own window: activating it in the main
    /// window would close Home or hide a document. Its window takes a restarted pane's new
    /// terminal, and the keys, on the workspace's next notify ([`PaneWindow::follow`]), so that
    /// comes at once.
    pub(super) fn activate_unless_detached(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.detached.panes.contains_key(&pane) {
            cx.notify();
        } else {
            self.activate(pane, window, cx);
        }
    }

    pub(super) fn start_header_drag(&mut self, of: InHand, window: &Window) {
        self.drags.header =
            Some(HeaderDrag { of, shift: false, taken: false, at: window.mouse_position() });
        self.move_header_drag(window.mouse_position(), window.modifiers().shift);
    }

    pub(super) fn move_header_drag(&mut self, at: Point<Pixels>, shift: bool) {
        if let Some(drag) = self.drags.header.as_mut() {
            drag.at = at;
            // For a tab Shift says nothing: let go in the window it is only moved.
            drag.shift |= shift && matches!(drag.of, InHand::Pane(_));
        }
    }

    /// Esc while a pane or a tab is dragged: nothing happens to it.
    pub(super) fn escape_drag(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
            self.drags.header = None;
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn take_header_drop(&mut self, pane: PaneId) {
        let of = InHand::Pane(pane);
        if let Some(drag) = self.drags.header.as_mut().filter(|drag| drag.of == of) {
            drag.taken = true;
        }
    }

    /// GPUI clears the active drag before the next render; that transition is its `dragend`.
    pub(super) fn finish_header_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drags.header.take() else { return };
        let Some(at) = should_tear_off(DragEnd {
            shift: drag.shift,
            taken: drag.taken,
            at: (drag.at.x.into(), drag.at.y.into()),
            window: self.window_size,
        }) else {
            return;
        };
        cx.defer_in(window, move |workspace, window, cx| {
            let leaves = match drag.of {
                InHand::Pane(pane) => workspace.leaves_window(pane).map(|()| pane),
                InHand::Tab(key) => {
                    // One that closed meanwhile.
                    let Some(index) = workspace.tabs.index_of_key(key) else { return };
                    let docked = workspace.tabs.tab(index).map(|tab| layout::panes(&tab.tree));
                    workspace.own_window(&docked.unwrap_or_default())
                }
            };
            match leaves {
                Ok(pane) => workspace.tear_off(pane, point(px(at.0), px(at.1)), window, cx),
                Err(why) => trunkr_ui::flash_refused(window, cx, why),
            }
        });
    }

    #[cfg(debug_assertions)]
    pub(super) fn tear_off_active(
        &mut self,
        _: &super::TearOffActive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tear_off(self.active, window.mouse_position(), window, cx);
    }

    /// Removes `pane` from its tab and opens the same live terminal entity in a child window.
    pub(super) fn tear_off(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.detached.panes.contains_key(&pane) {
            return;
        }
        // A block's pane (#940): SFTP goes into a window of its own, the rest stays.
        if self.is_block(pane) {
            return self.tear_off_block(pane, window, cx);
        }
        // Where it is now, also maximised: its other bounds are those it goes back to.
        let parent = window.bounds().origin;
        let screen = (f32::from(parent.x + at.x), f32::from(parent.y + at.y));
        let measured =
            self.drags.pane_bounds.get(&pane).map(|s| s.bounds.get().size).unwrap_or_default();
        let bounds = pane_window_bounds(screen, (measured.width.into(), measured.height.into()));
        let bounds =
            Bounds::new(point(px(bounds.0), px(bounds.1)), size(px(bounds.2), px(bounds.3)));
        let opens = crate::placed(bounds, window, cx);
        self.open_own_window(pane, opens, window, cx);
    }

    /// Takes `pane` out of its tab into a window of its own, which opens as `opens` says.
    pub(super) fn open_own_window(
        &mut self,
        pane: PaneId,
        opens: WindowOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.tab_of(pane) else { return };
        let Some(tab) = self.tabs.tab(index).cloned() else { return };
        let root = tab
            .open_root
            .as_deref()
            .or_else(|| self.panes.get(&pane)?.cwd.to_str())
            .unwrap_or_default()
            .to_owned();
        let name = self.pane_label(pane, cx);
        let Some((tab_key, detached)) = self.tabs.detach_pane(pane, self.active, &root) else {
            return;
        };
        self.maximized.remove(&pane);
        self.end_rename_of(pane);
        // One of a tab that is not in front leaves what the user is at.
        if index == self.tabs.active_index()
            && let Some((_, selected)) = detached.rest.as_ref()
            && let Some(selected) = layout::pane_of(selected)
        {
            self.active = selected;
        }

        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let origin = config.map_or_else(
            || Origin { label: tab.title.clone(), kind: trunkr_core::tearoff::OriginKind::Tab },
            |config| origin(config, &tab.title, tab.workspace_id.as_deref()),
        );
        let options = WindowOptions {
            titlebar: Some(window_chrome::titlebar(window_title(&name, Some(&origin)))),
            window_min_size: Some(size(px(PANE_WINDOW_MIN.width), px(PANE_WINDOW_MIN.height))),
            app_id: crate::linux_app_id(),
            ..opens
        };
        let workspace = cx.weak_entity();
        let Some(terminal) = self.panes.get(&pane).map(|pane| pane.view.clone()) else {
            let active = detached.rest.as_ref().and_then(|(_, selected)| layout::pane_of(selected));
            self.tabs.attach_pane(tab_key, active, &detached.leaf);
            cx.notify();
            return;
        };
        let root_focus = terminal.read(cx).focus_handle().clone();
        let had_keys = root_focus.is_focused(window);
        let ended = self.ssh_ended_look(pane);
        let opened = cx.open_window(options, {
            let workspace = workspace.clone();
            let origin = origin.clone();
            move |window, cx| {
                cx.new(|cx| {
                    let init = PaneWindowInit { terminal, ended, name, origin, root_focus };
                    PaneWindow::new(workspace, pane, init, window, cx)
                })
            }
        });
        let Ok(handle) = opened else {
            let active = detached.rest.as_ref().and_then(|(_, selected)| layout::pane_of(selected));
            self.tabs.attach_pane(tab_key, active, &detached.leaf);
            cx.notify();
            return;
        };
        self.detached.order.push(pane);
        self.detached.saved = true;
        self.detached.panes.insert(
            pane,
            DetachedPane { tab: tab_key, leaf: detached.leaf, origin, window: handle, place: None },
        );
        // The keys do not go with the pane: back in this window, its chords and typing work.
        if had_keys {
            let left = self.active_docked().and_then(|id| self.panes.get(&id));
            let focus = left.map_or(self.focus.clone(), |p| p.view.read(cx).focus_handle().clone());
            window.focus(&focus, cx);
        }
        let rebind = workspace.clone();
        let _ = handle.update(cx, move |_, child, cx| {
            child.defer(cx, move |child, cx| {
                let _ = rebind.update(cx, |workspace, cx| {
                    workspace.bind_pane_events(pane, child, cx);
                    if let Some(view) = workspace.panes.get(&pane).map(|p| p.view.clone()) {
                        let focus = view.read(cx).focus_handle().clone();
                        child.focus(&focus, cx);
                    }
                });
            });
        });
        cx.notify();
    }

    /// A child window is closing: put its pane back into the same still-open tab. It takes the
    /// keyboard where that tab is what the user looks at, and brings nothing forward otherwise: a
    /// page with something typed in it stays.
    pub(super) fn redock_detached(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(detached) = self.detached.panes.remove(&pane) else { return };
        self.detached.order.retain(|&candidate| candidate != pane);
        let active = self
            .tabs
            .index_of_key(detached.tab)
            .and_then(|index| self.tabs.tab(index))
            .and_then(|tab| self.last_active(&tab.tree));
        if self.tabs.attach_pane(detached.tab, active, &detached.leaf).is_none() {
            self.dispose_detached_pane(pane, cx);
            cx.notify();
            return;
        }
        let front = self.tabs.index_of_key(detached.tab) == Some(self.tabs.active_index())
            && self.panes_in_front();
        match front {
            true => self.active = pane,
            false => self.mend_active(),
        }
        let workspace = cx.weak_entity();
        let main = self.main_window;
        let _ = main.update(cx, move |_, window, cx| {
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.bind_pane_events(pane, window, cx);
                    if front {
                        workspace.activate(pane, window, cx);
                    }
                });
            });
        });
        cx.notify();
    }

    pub(super) fn focus_detached(&self, pane: PaneId, cx: &mut App) -> bool {
        let Some(detached) = self.detached.panes.get(&pane) else { return false };
        let _ = detached.window.update(cx, |_, window, _| window.activate_window());
        true
    }

    /// Where a tab whose every pane is in a window of its own would be blank (#1187): one line
    /// that says so, Show to bring their windows to the front and Bring back to dock them again.
    pub(super) fn render_all_out(
        &self,
        tab: &Node,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !layout::panes(tab).is_empty() {
            return None;
        }
        let key = self.tabs.tab_key(self.tabs.active_index())?;
        let out = self.detached_in_tab(key);
        let (said, back) = match out.len() {
            0 => return None,
            1 => (ALL_OUT, "Bring back"),
            _ => (ALL_OUT_MANY, "Bring all back"),
        };
        let to_show = out.clone();
        let show = trunkr_ui::Button::new("all-out-show", "Show").on_press(cx.listener(
            move |this, _: &trunkr_ui::Pressed, _, cx| {
                for &pane in &to_show {
                    this.focus_detached(pane, cx);
                }
            },
        ));
        let back = trunkr_ui::Button::new("all-out-back", back).on_press(cx.listener(
            move |this, _: &trunkr_ui::Pressed, _, cx| {
                for &pane in &out {
                    this.bring_back(pane, cx);
                }
            },
        ));
        let line = div().text_color(hsla(t.text_dim)).child(said);
        let el = stepping_in(div(), &self.empty_focus)
            .track_focus(&self.empty_focus)
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .font_family(ui_font())
            .debug_selector(|| "all-out".into())
            .child(line)
            .child(div().flex().gap(px(8.0)).child(show).child(back));
        Some(el.into_any_element())
    }

    /// Pane `pane` back in its tab, and its own window closed, as closing that window does: from
    /// that window, after this update, so the main window is free to bind and focus the pane.
    pub(super) fn bring_back(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(own) = self.detached.panes.get(&pane).map(|d| d.window) else { return };
        let ws = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = own.update(cx, |_, window, cx| {
                let _ = ws.update(cx, |ws, cx| ws.redock_detached(pane, cx));
                window.remove_window();
            });
        });
    }

    pub(super) fn detached_in_tab(&self, tab: TabKey) -> Vec<PaneId> {
        self.detached
            .order
            .iter()
            .copied()
            .filter(|pane| {
                self.detached.panes.get(pane).is_some_and(|detached| detached.tab == tab)
            })
            .collect()
    }

    pub(super) fn panes_in_tab(&self, index: usize) -> Vec<PaneId> {
        let mut panes =
            self.tabs.tab(index).map(|tab| layout::panes(&tab.tree)).unwrap_or_default();
        if let Some(key) = self.tabs.tab_key(index) {
            panes.extend(self.detached_in_tab(key));
        }
        panes
    }

    pub(super) fn tab_index_of_pane(&self, pane: PaneId) -> Option<usize> {
        self.tabs.tab_of(pane).or_else(|| {
            let key = self.detached.panes.get(&pane)?.tab;
            self.tabs.index_of_key(key)
        })
    }

    pub(super) fn detached_leaf(&self, pane: PaneId) -> Option<&Node> {
        self.detached.panes.get(&pane).map(|detached| &detached.leaf)
    }

    /// Runs `edit` (a `Tabs` setter) on `pane`'s leaf: in its tab, or, torn off, the one its own
    /// window keeps, which no tab holds.
    pub(super) fn edit_leaf(&mut self, pane: PaneId, edit: impl FnOnce(&mut Tabs)) {
        match self.detached.panes.get_mut(&pane) {
            Some(detached) => detached.leaf = Tabs::edit_lone(&detached.leaf, edit),
            None => edit(&mut self.tabs),
        }
    }

    /// `pane`, new in a tab, active, and its tab in front. A menu in a torn-off window opened it: the
    /// main window comes forward with it, or the keyboard would go to a pane that window does not
    /// hold.
    pub(super) fn activate_in_main(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tab_index_of_pane(pane) {
            self.tabs.select(index);
        }
        if window.window_handle() == self.main_window {
            return self.activate(pane, window, cx);
        }
        let workspace = cx.weak_entity();
        let _ = self.main_window.update(cx, move |_, window, cx| {
            window.activate_window();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.activate(pane, window, cx));
            });
        });
    }

    /// Does `act` in the main window, where the cards over it are drawn: at once if it is asked for
    /// there, else that window comes in front for it.
    pub(super) fn in_main(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if window.window_handle() == self.main_window {
            return act(self, window, cx);
        }
        let workspace = cx.weak_entity();
        let _ = self.main_window.update(cx, move |_, window, cx| {
            window.activate_window();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |ws, cx| act(ws, window, cx));
            });
        });
    }

    /// The window `pane` is in now: its own while torn off, else the main one.
    pub(super) fn window_of(&self, pane: PaneId) -> AnyWindowHandle {
        self.detached.panes.get(&pane).map_or(self.main_window, |detached| detached.window.into())
    }

    /// The main window is in front again (Alt+Tab from a torn-off pane's window): its chords act
    /// on its own pane again, its tab's last active one (#417). Only `active` follows: the
    /// window's focus stayed there, and an activation would close Home or hide an open document.
    pub(super) fn active_back_from_tearoff(&mut self, cx: &mut Context<Self>) {
        if !self.detached.panes.contains_key(&self.active) || self.tabs.count() == 0 {
            return;
        }
        if let Some(id) = self.last_active(self.tabs.active()) {
            self.active = id;
            cx.notify();
        }
    }

    /// The active pane for the main window's chords (close, maximize, find), unless it is out in
    /// a window of its own: still active when its tab has no pane left to take over (#417).
    /// Split, swap and flip look it up in the active tab's tree, which it is not in.
    pub(super) fn active_docked(&self) -> Option<PaneId> {
        (!self.detached.panes.contains_key(&self.active)).then_some(self.active)
    }

    pub(super) fn abandon_detached(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(detached) = self.detached.panes.remove(&pane) else { return };
        self.detached.order.retain(|&candidate| candidate != pane);
        let _ = detached.window.update(cx, |_, window, _| window.remove_window());
        self.dispose_detached_pane(pane, cx);
    }

    /// Before tab `index` closes or starts over: its panes out in windows of their own are back in
    /// its tree, so the tab comes back with them, and their windows and programs go.
    pub(super) fn take_back_detached(&mut self, index: usize, cx: &mut Context<Self>) {
        let out = self.tabs.tab_key(index).map(|key| self.detached_in_tab(key)).unwrap_or_default();
        if out.is_empty() {
            return;
        }
        let whole = self.whole_tree(index);
        for pane in out {
            self.abandon_detached(pane, cx);
        }
        if let Some(tree) = whole {
            self.tabs.set_tree(index, tree);
        }
    }

    fn dispose_detached_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.tabs.forget_torn_off(pane);
        self.forget_pane(pane, cx);
    }

    /// Puts every torn-off pane's leaf back into its tab in `tabs`, in the order they left, each
    /// beside the pane put back there before it, else the one of that tab active last. Per pane,
    /// whether it found its tab.
    fn attach_detached(&self, tabs: &mut Tabs) -> Vec<(PaneId, bool)> {
        let mut returned = Vec::<(TabKey, PaneId)>::new();
        let mut attached = Vec::new();
        for &pane in &self.detached.order {
            let Some(detached) = self.detached.panes.get(&pane) else { continue };
            let active = returned
                .iter()
                .rev()
                .find_map(|&(tab, pane)| (tab == detached.tab).then_some(pane))
                .or_else(|| {
                    tabs.index_of_key(detached.tab)
                        .and_then(|index| tabs.tab(index))
                        .and_then(|tab| self.last_active(&tab.tree))
                });
            let back = tabs.attach_pane(detached.tab, active, &detached.leaf);
            if let Some(back) = back {
                returned.push((detached.tab, back));
            }
            attached.push((pane, back.is_some()));
        }
        attached
    }

    /// The tabs as the session saves them: the panes out in windows of their own back in their
    /// tabs, so a snapshot taken while they are out (the autosave) keeps them (#312).
    pub(super) fn tabs_for_save(&self) -> Cow<'_, Tabs> {
        if self.detached.order.is_empty() {
            return Cow::Borrowed(&self.tabs);
        }
        let mut tabs = self.tabs.clone();
        self.attach_detached(&mut tabs);
        Cow::Owned(tabs)
    }

    /// Before the final session snapshot, every live pane must be back in a tab tree.
    pub(super) fn redock_all_for_save(&mut self, cx: &mut Context<Self>) {
        // They come back at the next start.
        self.detached.back = self.own_places();
        let mut tabs = self.tabs.clone();
        let attached = self.attach_detached(&mut tabs);
        self.tabs = tabs;
        self.detached.order.clear();
        for (pane, back) in attached {
            let Some(detached) = self.detached.panes.remove(&pane) else { continue };
            if !back {
                self.dispose_detached_pane(pane, cx);
            }
            let _ = detached.window.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Tab/workspace renames follow a pane that is out, in its window's title.
    pub(super) fn refresh_detached_origins(&mut self, cx: &mut Context<Self>) {
        // Every render comes through here: the config is only borrowed, and the windows are told
        // after, so a frame copies nothing while no origin changed.
        if self.detached.panes.is_empty() {
            return;
        }
        let config = cx.try_global::<AppConfig>().map(|config| &config.0.config);
        let mut changed = Vec::new();
        for detached in self.detached.panes.values_mut() {
            let Some(index) = self.tabs.index_of_key(detached.tab) else { continue };
            let Some(tab) = self.tabs.tab(index) else { continue };
            let next = config.map_or_else(
                || Origin { label: tab.title.clone(), kind: trunkr_core::tearoff::OriginKind::Tab },
                |config| origin(config, &tab.title, tab.workspace_id.as_deref()),
            );
            if detached.origin == next {
                continue;
            }
            detached.origin = next.clone();
            changed.push((detached.window, next));
        }
        for (handle, next) in changed {
            let _ = handle.update(cx, move |pane_window, window, _| {
                pane_window.origin = next;
                window
                    .set_window_title(&window_title(&pane_window.name, Some(&pane_window.origin)));
                window.refresh();
            });
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::agent_asks::tests as asks;
    use super::*;
    use crate::pane::Shell;
    use crate::workspace::memory::MemoryPanel;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use std::cell::Cell;
    use std::rc::Rc;
    use trunkr_core::palette::ThemeId;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::memory::BucketRef;
    use trunkr_pulse::{Agent, Key, PulseInfo, Status};
    use trunkr_ui::MenuItem;

    /// Panes 1 and 2 side by side in a tab of the workspace "web", whose panes run `npm run dev`.
    pub(in crate::workspace) fn setup(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_with(cx, json!([]))
    }

    /// [`setup`] with these `claudeAccounts`.
    fn setup_with(
        cx: &mut TestAppContext,
        accounts: serde_json::Value,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_of(cx, accounts, json!({}))
    }

    /// [`setup`] where the last run left windows of their own at these places.
    pub(in crate::workspace) fn setup_kept(
        cx: &mut TestAppContext,
        places: serde_json::Value,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_of(cx, json!([]), json!({"ownWindows": places}))
    }

    fn setup_of(
        cx: &mut TestAppContext,
        accounts: serde_json::Value,
        ui: serde_json::Value,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let root = std::env::temp_dir().to_string_lossy().into_owned();
        file.config.insert(
            "workspaces".into(),
            json!([{"id":"web", "name":"Web", "rootCwd":root, "startCommand":"npm run dev",
                    "grid":{"rows":1,"cols":2}}]),
        );
        file.config.insert("claudeAccounts".into(), accounts);
        file.config.insert("ui".into(), ui);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=2).map(|id| (id, PaneLaunch::default())).collect();
            let mut tabs = Tabs::new(&ids);
            tabs.rename_tab(0, "Web");
            tabs.set_workspace(0, Some(("web".into(), root)));
            // Panes whose shells never started: a torn-off window needs a view, not a shell.
            let shells = ids
                .into_iter()
                .map(|(id, launch)| {
                    let none = || "none".to_owned();
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
                    )
                    .unwrap();
                    (id, launch, shell)
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    /// #578: the sidebar's menu on a torn-off pane, and a restart picked in it, leave the main
    /// window alone: Home stays open and its active pane stays the active one.
    #[gpui::test]
    fn a_torn_off_panes_row_menu_leaves_the_main_window_alone(cx: &mut TestAppContext) {
        const SHELL: &str = if cfg!(windows) { "cmd" } else { "sh" };
        let (view, cx) = setup(cx);
        // A real shell starts on the switch, and its terminal reads the theme.
        cx.update(|_, cx| cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default())));
        // A plain tab: its workspace's held start command would put a card up, whose notify
        // would hide a missing one.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.set_workspace(0, None)));
        tear_off(&view, 2, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        cx.run_until_parked();
        let before = cx.update(|_, cx| view.read(cx).active);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let alone = |cx: &mut VisualTestContext, what: &str| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert!(ws.page.is_some(), "{what} closed Home");
                assert_eq!(ws.active, before, "{what} made the torn-off pane active");
            })
        };
        let at = point(px(10.), px(10.));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.row_menu_items(2, at, cx)));
        cx.run_until_parked();
        alone(cx, "its row's menu");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.switch_model(2, "sonnet", window, cx)));
        cx.run_until_parked();
        alone(cx, "a model pick");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.switch_shell(2, Some(SHELL.into()), window, cx))
        });
        // Its own window shows the new terminal at once, not on some later notify.
        let new = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        let shown = own.update(cx, |pw, _, _| pw.terminal == new).unwrap();
        assert!(shown, "the torn-off window kept the old terminal");
        cx.run_until_parked();
        alone(cx, "a shell switch");
        own.update(cx, |_, window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)))
            .unwrap();
        cx.run_until_parked();
    }

    /// #610: a menu on the row of a pane that is not on screen changes nothing until something is
    /// picked in it: then the layout comes back first, so the pane it acts on is seen.
    #[gpui::test]
    fn a_row_menu_behind_a_maximized_pane_restores_the_layout(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let at = point(px(10.), px(10.));
        let pick = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.maximized.insert(1);
                let items = ws.row_menu_items(2, at, cx);
                assert!(ws.maximized.contains(&1), "the menu alone undid the maximize");
                assert_eq!(ws.active, 1);
                items.into_iter().find_map(|item| match item {
                    MenuItem::Tiles(tiles) => tiles.into_iter().find(|tile| tile.label == "Right"),
                    _ => None,
                })
            })
        });
        let pick = pick.expect("no split in the row's menu").on_select;
        cx.update(|window, cx| {
            pick(window, cx);
            let ws = view.read(cx);
            assert!(!ws.maximized.contains(&1), "pane 2 stayed hidden behind pane 1");
            assert_eq!(ws.tabs.count(), 1);
        });
    }

    /// #612: "Agent settings", picked in a torn-off pane's menu, opens Settings on
    /// Agents in the main window, where Settings draws.
    #[gpui::test]
    fn agent_settings_from_a_torn_off_pane_opens_in_the_main_window(cx: &mut TestAppContext) {
        let (view, cx) = setup_with(cx, json!([{"id": "w", "name": "Work", "kind": "login"}]));
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let open = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.account_list(2, cx).into_iter().find_map(|i| match i {
                    MenuItem::Item { label, on_select, .. } if label == "Agent settings" => {
                        Some(on_select)
                    }
                    _ => None,
                })
            })
        });
        let open = open.expect("no Agent settings row out there");
        own.update(cx, |_, window, cx| open(window, cx)).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let (panel, _) = ws.open.settings.as_ref().expect("Settings did not open");
            assert_eq!(panel.read(cx).cat, super::super::settings::Cat::Agents);
        });
    }

    /// #815: the way back to Graphite works from a torn-off pane's window too.
    #[gpui::test]
    fn the_way_back_works_in_a_torn_off_window(cx: &mut TestAppContext) {
        use trunkr_core::theme_file::Palette;
        let (view, cx) = setup(cx);
        let nord = Palette::builtin(ThemeId::Nord);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.apply_theme(nord, None, cx)));
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let mut win = VisualTestContext::from_window(own.into(), &cx.cx);
        win.update(|window, _| window.activate_window());
        let keys = if cfg!(target_os = "macos") { "cmd-shift-r" } else { "ctrl-shift-r" };
        win.simulate_keystrokes(keys);
        let graphite = Palette::builtin(ThemeId::Graphite);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), graphite));
    }

    /// WHEN the agent of a pane in its own window asks THEN that window says so in a line, where
    /// nothing can be answered; WHEN the user presses Show there THEN the main window comes to the
    /// front, with the card, which waits anew; WHEN the question is answered THEN the line goes.
    #[gpui::test]
    fn a_torn_off_pane_says_that_its_agent_asks(cx: &mut TestAppContext) {
        let here = tempfile::tempdir().unwrap();
        let (view, cx) = asks::setup_with(cx, here.path(), 2, None);
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let mut win = VisualTestContext::from_window(own.into(), &cx.cx);
        let draw = |win: &mut VisualTestContext| {
            win.run_until_parked();
            win.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        };
        win.update(|window, _| window.activate_window());
        draw(&mut win);
        assert!(win.debug_bounds("tearoff-asks").is_none(), "nobody asks");
        asks::ask(&view, 1, here.path().into(), cx);
        draw(&mut win);
        assert!(win.debug_bounds("tearoff-asks").is_none(), "another pane's question");
        asks::ask(&view, 2, here.path().into(), cx);
        draw(&mut win);
        let line = win.debug_bounds("tearoff-asks").expect("the line");
        assert!(line.size.height > px(20.0), "{line:?}");
        for (at, label) in ["agent-ask-2-Open", "agent-ask-2-No"].into_iter().enumerate() {
            assert!(win.debug_bounds(label).is_none(), "answer {at} in the pane's window");
        }
        let front = |cx: &mut VisualTestContext| cx.update(|window, _| window.is_window_active());
        assert!(!front(cx));
        draw(cx);
        draw(cx);
        let from = std::time::Instant::now();
        let show = win.debug_bounds("tearoff-asks-show").expect("Show");
        win.simulate_click(show.center(), gpui::Modifiers::none());
        assert!(front(cx), "the main window stayed behind");
        draw(cx);
        assert!(cx.debug_bounds("agent-ask-2-Open").is_some(), "no card there");
        assert!(asks::waits_since(&view, 2, cx) >= from, "a click meant for this window counts");
        assert_eq!(cx.update(|_, cx| view.read(cx).asks.len()), 2, "Show answered");
        asks::click_of(2, "No", cx);
        draw(&mut win);
        assert!(win.debug_bounds("tearoff-asks").is_none(), "nothing is asked any more");
    }

    /// #675: ⋯ in a torn-off window's header, its title bar, hangs its menu below the bar, clear
    /// of the window buttons (`OverlayHost::set_title_bar`).
    #[gpui::test]
    fn a_torn_off_headers_menu_hangs_below_its_title_bar(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let mut win = VisualTestContext::from_window(own.into(), &cx.cx);
        let draw = |win: &mut VisualTestContext| {
            win.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            win.run_until_parked();
        };
        win.update(|window, _| window.activate_window());
        draw(&mut win);
        let more = win.debug_bounds("tearoff-more").expect("⋯ is drawn");
        win.simulate_click(more.center(), gpui::Modifiers::none());
        draw(&mut win);
        let menu = win.debug_bounds("menu").expect("no menu");
        let bar = px(window_chrome::TITLE_BAR_HEIGHT);
        assert!(menu.top() >= bar, "over the title bar: {menu:?}");
        assert!(menu.top() <= bar + px(8.0), "away from the bar: {menu:?}");
        assert!((menu.right() - more.right()).abs() <= px(0.5), "not on ⋯'s right edge: {menu:?}");
    }

    /// #835, #965: WHEN a torn-off pane's window is narrow and its agent asks and the pane has a hint
    /// to show THEN the state's mark and the name are still on the bar, and a press on the name is
    /// left to the window (Windows starts the move only when no handler stops the press); a press on
    /// ⋯ is its own. WHEN it is wide THEN the hint shows too.
    #[gpui::test]
    fn a_torn_off_windows_bar_keeps_the_mark_and_moves_by_the_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| assert!(ws.tabs.rename(2, "fixing the login"))));
        let asking = PulseInfo {
            status: Status::Waiting,
            needs_approval: true,
            label: "x".into(),
            detail: Some("Delete 3 files in the build folders?".into()),
            ..Default::default()
        };
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(asking, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.hint(2, "Nothing to copy", true, cx)));
        let mut win = VisualTestContext::from_window(own.into(), &cx.cx);
        let draw = |win: &mut VisualTestContext| {
            win.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            win.run_until_parked();
        };
        // Whether a left press at `at` goes on to the window: false when a handler kept it.
        let press = |at: Point<Pixels>, win: &mut VisualTestContext| {
            let left = gpui::MouseButton::Left;
            let none = gpui::Modifiers::none();
            let down = gpui::MouseDownEvent {
                button: left,
                position: at,
                modifiers: none,
                click_count: 1,
                first_mouse: false,
            };
            let up =
                gpui::MouseUpEvent { button: left, position: at, modifiers: none, click_count: 1 };
            let result = win.update(|window, cx| {
                window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx)
            });
            win.update(|window, cx| window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx));
            result.propagate
        };
        let min = trunkr_core::tearoff::PANE_WINDOW_MIN.width;
        for w in [1200.0, 600.0, min] {
            win.simulate_resize(size(px(w), px(400.0)));
            draw(&mut win);
            let shown = |what: &'static str, win: &mut VisualTestContext| {
                win.debug_bounds(what).filter(|b| b.size.width > px(0.5))
            };
            let name = shown("tearoff-name", &mut win).expect("the name");
            let mark = shown("pane-mark-2", &mut win).expect("the mark");
            let more = shown("tearoff-more", &mut win).expect("⋯");
            assert!(name.right() <= mark.left() && mark.right() <= more.left(), "at {w} px");
            if w > 1000.0 {
                let hint = shown("pane-hint-2", &mut win).expect("the hint");
                assert!(name.right() <= hint.left() && hint.right() <= mark.left(), "{hint:?}");
            }
            assert!(press(name.center(), &mut win), "at {w} px a press on the name was kept");
            draw(&mut win);
            assert!(!press(more.center(), &mut win), "at {w} px a press on ⋯ went to the window");
            // That press opened ⋯'s menu: Escape closes it again.
            win.simulate_keystrokes("escape");
            draw(&mut win);
        }
    }

    /// #578: a torn-off pane's menu keeps only what it can do out there: no rows that need a tab,
    /// and Close pane without Alt+W, which goes to the shell in that window.
    #[gpui::test]
    fn a_detached_pane_has_no_tab_rows(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        let at = point(px(0.), px(0.));
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.header_menu_items(2, at, cx)));
        let shown: Vec<(String, Option<String>)> = items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Item { label, right, .. } => {
                    Some((label.to_string(), right.as_ref().map(|r| r.to_string())))
                }
                MenuItem::Submenu { label, .. } => Some((label.to_string(), None)),
                _ => None,
            })
            // The shell runs in this checkout, and git may have told of it already.
            .filter(|(label, _)| label != "Git")
            .collect();
        // It never started here, so what starts it comes first.
        let want = ["Try again", "Bring back to the tab", "Copy path", "Connection", "Close pane"];
        let want = want.map(|row| (row.to_string(), None));
        assert_eq!(shown, want, "a torn-off pane's menu");
    }

    /// Its row in the sidebar renames it like any other. Its own window has no field for that.
    #[gpui::test]
    fn a_torn_off_pane_is_renamed_in_its_row(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        let offers = |in_row: bool, cx: &mut VisualTestContext| {
            let at = point(px(0.), px(0.));
            let items = cx.update(|_, cx| {
                view.update(cx, |ws, cx| match in_row {
                    true => ws.row_menu_items(2, at, cx),
                    false => ws.header_menu_items(2, at, cx),
                })
            });
            items
                .iter()
                .any(|i| matches!(i, MenuItem::Item { label, .. } if label.starts_with("Rename")))
        };
        assert_eq!((offers(true, cx), offers(false, cx)), (true, false));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.begin_rename(2, window, cx);
                assert!(ws.renaming.is_none(), "a field nobody sees");
                ws.rename_in_row(2, window, cx);
                assert!(ws.renaming.is_some(), "nothing happens");
            })
        });
        cx.run_until_parked();
        cx.simulate_input("Tests");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).pane_label(2, cx), "Tests"));
    }

    pub(in crate::workspace) fn tear_off(
        view: &Entity<Workspace>,
        pane: PaneId,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.tear_off(pane, point(px(10.), px(10.)), window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).detached.panes.contains_key(&pane)));
    }

    /// WHEN a pane is let go near a screen's edge THEN all of its window is on that screen.
    #[gpui::test]
    fn a_torn_off_panes_window_opens_whole_on_the_screen(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let screen = cx.update(|_, cx| cx.primary_display().unwrap().bounds());
        let at = screen.bottom_right() - point(px(100.), px(50.));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.tear_off(2, at, window, cx)));
        cx.run_until_parked();
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let opened = own.update(cx, |_, window, _| window.bounds()).unwrap();
        assert!(opened.size.width >= px(640.), "{opened:?}");
        assert!(opened.origin.x >= screen.origin.x && opened.origin.y >= screen.origin.y);
        assert!(opened.right() <= screen.right() && opened.bottom() <= screen.bottom());
    }

    /// WHEN the app's window is on another screen than the main one THEN a window of its own opens on
    /// that one: a torn-off pane's, and the one that copies files.
    #[gpui::test]
    fn a_window_of_its_own_opens_on_the_screen_of_the_one_it_comes_from(cx: &mut TestAppContext) {
        let [main, other] = [1, 2].map(gpui::DisplayId::new);
        cx.simulate_display_added(other, None);
        cx.simulate_display_removed(main);
        let (_view, cx) = setup(cx);
        // The main one is there again, and the first.
        cx.simulate_display_added(main, None);
        cx.simulate_display_removed(other);
        cx.simulate_display_added(other, None);
        cx.update(|window, cx| {
            assert_eq!(cx.primary_display().map(|screen| screen.id()), Some(main));
            assert_eq!(window.display(cx).map(|screen| screen.id()), Some(other));
            let at = Bounds::new(point(px(40.), px(40.)), size(px(1040.), px(660.)));
            let options = crate::placed(at, window, cx);
            assert_eq!(options.display_id, Some(other));
            assert_eq!(options.window_bounds.map(|bounds| bounds.get_bounds()), Some(at));
        });
    }

    /// macOS's Quit (`mac_menu`) is the window's ×: `should_close` decides, so a running session
    /// is asked about first. Dispatched in the window, as a menu item or Cmd+Q is.
    #[gpui::test]
    fn quit_with_nothing_running_closes_the_window(cx: &mut TestAppContext) {
        let (_view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|_, cx| crate::mac_menu::init(cx));
        cx.dispatch_action(crate::mac_menu::Quit);
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "nothing to ask: the window goes");
    }

    /// A Shift-drag let go on another pane is refused there, so the pane still tears off.
    #[gpui::test]
    fn a_shift_drag_let_go_on_a_pane_tears_it_off(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.start_header_drag(InHand::Pane(2), window);
                ws.drags.shift = true;
                ws.move_header_drag(point(px(10.), px(10.)), true);
                ws.drop_on_pane(2, 1, window, cx);
                ws.finish_header_drag(window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).detached.panes.contains_key(&2), "not torn off"));
    }

    /// A torn-off pane closed from inside its own window (a restart that did not start) takes
    /// that window with it.
    #[gpui::test]
    fn a_pane_closed_from_its_own_window_takes_the_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let terminal = cx.update(|_, cx| view.read(cx).panes[&2].view.downgrade());
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        own.update(cx, |_, window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)))
            .unwrap();
        cx.run_until_parked();
        assert!(own.update(cx, |_, _, _| ()).is_err(), "its window stays open");
        cx.update(|_, cx| assert!(!view.read(cx).detached.panes.contains_key(&2)));
        assert!(terminal.upgrade().is_none(), "the closed pane's terminal runs on");
    }

    /// #936: the platform may keep a closed window's input handler (gpui on Windows does after
    /// the window's × closed it; the test platform keeps its active window's): a torn-off pane
    /// closed from its own window lets go of its terminal all the same. It used to run on, unseen.
    #[gpui::test]
    fn a_closed_pane_lets_go_of_its_terminal_while_its_window_lives_on(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let torn = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        let terminal = torn.downgrade();
        tear_off(&view, 2, cx);
        let own: AnyWindowHandle =
            cx.update(|_, cx| view.read(cx).detached.panes[&2].window).into();
        // Active, its terminal focused and drawn: the platform holds that window's input handler.
        own.update(cx, |_, window, cx| {
            window.activate_window();
            let focus = torn.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        })
        .unwrap();
        cx.run_until_parked();
        own.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(torn.read(cx).focus_handle().is_focused(window), "its terminal has no focus");
        })
        .unwrap();
        drop(torn);
        own.update(cx, |_, window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)))
            .unwrap();
        cx.run_until_parked();
        assert!(own.update(cx, |_, _, _| ()).is_err(), "its window stays open");
        assert!(terminal.upgrade().is_none(), "the closed pane's terminal runs on");
    }

    /// #936: put back by its window's × (the platform keeping that window's input handler) and
    /// then closed in its tab, a pane lets go of its terminal too.
    #[gpui::test]
    fn a_pane_put_back_by_its_windows_close_lets_go_of_its_terminal(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let torn = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        let terminal = torn.downgrade();
        tear_off(&view, 2, cx);
        let own: AnyWindowHandle =
            cx.update(|_, cx| view.read(cx).detached.panes[&2].window).into();
        own.update(cx, |_, window, cx| {
            window.activate_window();
            let focus = torn.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        })
        .unwrap();
        cx.run_until_parked();
        own.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(torn.read(cx).focus_handle().is_focused(window), "its terminal has no focus");
        })
        .unwrap();
        drop(torn);
        // The window's ×: `should_close` puts the pane back, then the platform closes the window.
        assert!(VisualTestContext::from_window(own, &cx.cx).simulate_close());
        own.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).tabs.leaf(2).is_some(), "not back in its tab"));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)));
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        assert!(terminal.upgrade().is_none(), "the closed pane's terminal runs on");
    }

    /// Clicked into a torn-off pane, then Alt+Tab back: the main window's chords act on its own
    /// pane again. Alt+W arms that one; it used to close the pane out in its own window (#417).
    #[gpui::test]
    fn back_in_the_main_window_its_chords_act_on_its_own_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, _| window.activate_window());
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        own.update(cx, |_, window, _| window.activate_window()).unwrap();
        let torn = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        torn.update(cx, |_, cx| cx.emit(crate::pane::PaneEvent::Focused));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 1, "the chords hit the torn-off pane"));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.close_active(&crate::workspace::ClosePane, window, cx))
        });
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.panes.contains_key(&1) && ws.panes.contains_key(&2));
        });
    }

    /// A tab's only pane torn off stays active, as no other pane is there to take over. The main
    /// window's Alt+W twice leaves it alone all the same; it used to close it (#417).
    #[gpui::test]
    fn the_main_windows_close_leaves_a_torn_off_pane_alone(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        tear_off(&view, 1, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                assert!(ws.detached.panes.contains_key(&ws.active));
                ws.close_active(&crate::workspace::ClosePane, window, cx);
                ws.close_active(&crate::workspace::ClosePane, window, cx);
            })
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.detached.panes.len(), 2, "a pane out in its own window was closed");
        });
    }

    /// #1187: WHEN a tab's only pane moves to its own window THEN the main window says
    /// where it is; its Bring back docks it and closes that window.
    #[gpui::test]
    fn a_tab_with_its_panes_out_says_where_they_are(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        crate::workspace::areas::tests::draw(cx);
        assert!(cx.debug_bounds("all-out").is_none(), "a pane is still in the tab");
        tear_off(&view, 1, cx);
        crate::workspace::areas::tests::draw(cx);
        assert!(cx.debug_bounds("all-out").is_some(), "the tab is blank");
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&1].window);
        // As a click in the main window: inside its update.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.bring_back(1, cx)));
        cx.run_until_parked();
        crate::workspace::areas::tests::draw(cx);
        assert!(own.update(cx, |_, _, _| ()).is_err(), "its window stays open");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.detached.panes.contains_key(&1));
            assert_eq!(ws.active, 1, "not the active pane again");
        });
        assert!(cx.debug_bounds("all-out").is_none());
    }

    /// Its page works by key: Show has the keyboard, the arrows go on to Bring back, Enter presses.
    #[gpui::test]
    fn a_tab_with_its_panes_out_works_by_key(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let draw = |cx: &mut VisualTestContext| {
            for _ in 0..3 {
                crate::workspace::areas::tests::draw(cx);
                cx.run_until_parked();
            }
        };
        tear_off(&view, 2, cx);
        tear_off(&view, 1, cx);
        cx.update(|window, _| window.activate_window());
        // Back at its tab, as after a click on it.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.keys_to_panes(window, cx)));
        draw(cx);
        cx.simulate_keystrokes("right enter");
        draw(cx);
        cx.update(|_, cx| {
            let out = view.read(cx).detached.panes.len();
            assert_eq!(out, 0, "Enter did not press Bring all back");
        });
    }

    /// The last pane of the last tab, out in its own window, closed from the main window (Ctrl+K,
    /// a chord): Home shows. It used to leave the main window blank (#417).
    #[gpui::test]
    fn the_last_torn_off_pane_closed_from_the_main_window_shows_home(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.update(|_, cx| assert!(view.read(cx).page.is_none(), "the tab of pane 2 stays"));
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)));
        cx.run_until_parked();
        assert!(own.update(cx, |_, _, _| ()).is_err(), "its window stays open");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 0);
            assert!(ws.page.is_some(), "no Home: the main window stays blank");
        });
    }

    /// The leaves of the saved session's first tab.
    fn saved_panes(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PaneId> {
        cx.update(|_, cx| layout::panes(&view.read(cx).session_state().0["tabs"][0]["tree"]))
    }

    /// #836: WHEN a pane of a saved workspace is torn off THEN the saved workspace keeps it at its
    /// place; WHEN the tab is closed and the workspace opened again THEN it is back with the
    /// others; WHEN it is closed from its own window THEN it leaves the saved workspace.
    #[gpui::test]
    fn a_torn_off_pane_stays_in_its_saved_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        name_ada_and_bea(&view, cx);
        tear_off(&view, 1, cx);
        assert_eq!(saved_names(cx), ["Ada", "Bea"], "the torn-off pane left the workspace");

        // Closed while Ada is out, then opened again: she is back, at her place.
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default()));
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, cx| {
                ws.launcher = crate::launch::Launcher::without_shells(&config);
                ws.close_tab_at(0, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("web", window, cx)));
        cx.run_until_parked();
        let panes = cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tabs.tab_of_workspace("web").expect("not opened");
            let panes = layout::panes(&ws.tabs.tab(index).unwrap().tree);
            let names: Vec<_> = panes.iter().map(|&p| ws.pane_label(p, cx).to_string()).collect();
            assert_eq!(names, ["Ada", "Bea"], "not back with the others");
            panes
        });

        // Closed from its own window, it leaves the workspace.
        tear_off(&view, panes[0], cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&panes[0]].window);
        own.update(cx, |_, window, cx| {
            view.update(cx, |ws, cx| ws.close_pane(panes[0], window, cx))
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(saved_names(cx), ["Bea"], "a closed pane stayed in the workspace");
    }

    /// WHEN a saved tab with a pane out in a window of its own is closed and Undo or Alt+T opens it
    /// again THEN the pane is back in it, and the saved workspace is as it was.
    #[gpui::test]
    fn a_closed_tab_comes_back_with_the_pane_that_was_out(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        name_ada_and_bea(&view, cx);
        tear_off(&view, 1, cx);
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<AppConfig>().0.config["workspaces"][0]["tree"].clone())
        };
        let before = saved(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default()));
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, cx| {
                ws.launcher = crate::launch::Launcher::without_shells(&config);
                ws.close_tab_at(0, window, cx);
                assert!(ws.panes.is_empty() && ws.detached.panes.is_empty());
                ws.reopen_tab(&crate::workspace::ReopenTab, window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(saved(cx), before, "the saved workspace lost its pane");
        let open = cx.update(|_, cx| layout::panes(view.read(cx).tabs.active()).len());
        assert_eq!(open, 2);
    }

    /// The names of the "web" workspace's saved panes, in their order.
    fn saved_names(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let web = trunkr_core::workspaces::find(config, "web").unwrap();
            let leaves = trunkr_core::tree::all_leaf_ids(&web["tree"]);
            let name = |id: &&str| {
                let leaf = trunkr_core::tree::find_leaf(&web["tree"], id).unwrap();
                leaf["name"].as_str().unwrap_or_default().to_owned()
            };
            leaves.iter().map(name).collect()
        })
    }

    /// Names panes 1 and 2, so the workspace's tree is saved with both, Ada first.
    fn name_ada_and_bea(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.rename(1, "Ada");
                ws.tabs.rename(2, "Bea");
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(saved_names(cx), ["Ada", "Bea"]);
    }

    /// #836: a pane closed in the tab while another is out leaves the saved workspace, and the
    /// one out stays in it.
    #[gpui::test]
    fn a_pane_closed_while_another_is_out_leaves_the_saved_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        name_ada_and_bea(&view, cx);
        tear_off(&view, 1, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)));
        cx.run_until_parked();
        assert_eq!(saved_names(cx), ["Ada"], "a closed pane stayed in the workspace");
    }

    /// #836: a pane added in the tab while another is out joins the saved workspace, and the one
    /// out stays in it.
    #[gpui::test]
    fn a_pane_added_while_another_is_out_joins_the_saved_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        name_ada_and_bea(&view, cx);
        tear_off(&view, 1, cx);
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default()));
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, cx| {
                ws.launcher = crate::launch::Launcher::without_shells(&config);
                ws.split(trunkr_core::layout::Dir::Row, window, cx);
            })
        });
        cx.run_until_parked();
        let names = saved_names(cx);
        assert_eq!(names.len(), 3, "the new pane was not saved: {names:?}");
        assert!(names.contains(&"Ada".to_owned()), "the pane out left: {names:?}");
    }

    /// #836: both panes out, one closed with the × in its header (in its own window): it leaves
    /// the saved workspace, the other stays.
    #[gpui::test]
    fn a_torn_off_pane_closed_in_its_window_leaves_the_saved_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        name_ada_and_bea(&view, cx);
        tear_off(&view, 1, cx);
        tear_off(&view, 2, cx);
        assert_eq!(saved_names(cx), ["Ada", "Bea"], "a torn-off pane left the workspace");
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&1].window);
        own.update(cx, |_, window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(saved_names(cx), ["Bea"], "a closed pane stayed in the workspace");
    }

    /// WHEN the pane with the keyboard is torn off THEN the pane left in the main window has it
    /// there, and with none left the window itself: its chords work after Alt+Tab, unclicked.
    #[gpui::test]
    fn a_torn_off_pane_leaves_the_keyboard_in_the_main_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        tear_off(&view, 2, cx);
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.active, 1);
            assert!(ws.panes[&1].view.read(cx).focus_handle().is_focused(window), "no keyboard");
        });
        tear_off(&view, 1, cx);
        cx.update(|window, cx| {
            let ws = view.read(cx);
            for id in [1, 2] {
                let pane = ws.panes[&id].view.read(cx).focus_handle();
                assert!(
                    !pane.is_focused(window),
                    "the keys are with pane {id}, out of this window"
                );
            }
            assert!(ws.focus.contains_focused(window, cx), "no keyboard");
        });
    }

    /// Ctrl+K lists a pane out in its own window under its tab (#276), and a row goes to its pane.
    #[gpui::test]
    fn the_picker_lists_a_torn_off_pane_and_a_row_goes_to_a_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            let open = view.read(cx).open_panes(cx);
            let listed: Vec<(PaneId, &str)> = open.iter().map(|p| (p.id, p.tab.as_str())).collect();
            assert_eq!(listed, [(1, "Web"), (2, "Web")]);
            assert!(!open[0].needs_you);
        });
        let root = cx.update(|_, cx| view.read(cx).focus.clone());
        cx.update(|window, cx| {
            view.update(cx, |ws, _| ws.active = 2);
            root.dispatch_action(&crate::workspace::ShowPane { id: 1 }, window, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 1));
    }

    /// With a pane torn off, a subscription's window is whichever drew the workspace last. A pick
    /// from Ctrl+K lands in the main window all the same, with the keyboard back there (#276).
    #[gpui::test]
    fn a_picker_pick_lands_while_a_torn_off_window_drew_last(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.active = 2;
                ws.open_picker(&crate::workspace::OpenPicker::default(), window, cx);
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let picker = cx.update(|_, cx| view.read(cx).open.picker.as_ref().unwrap().0.clone());
        let pick = Box::new(crate::workspace::ShowPane { id: 1 });
        own.update(cx, |_, window, cx| {
            let closed = crate::picker::PickerEvent::Closed(Some(pick));
            view.update(cx, |ws, cx| ws.picker_closed(&picker, &closed, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.active, 1, "the pick went nowhere");
            assert!(ws.panes[&1].view.read(cx).focus_handle().is_focused(window), "no keyboard");
        });
    }

    #[gpui::test]
    fn the_autosave_keeps_panes_that_are_out_in_their_own_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.tab_of(2), None));
        assert_eq!(saved_panes(&view, cx), [1, 2]);
        // The last pane out too: the tab is saved with both, not as an empty tree, back in the
        // order they left.
        tear_off(&view, 1, cx);
        assert_eq!(saved_panes(&view, cx), [2, 1]);
        // Taking the snapshot puts nothing back: both are still out.
        let autosaved = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(layout::panes(&ws.tabs.session_tabs()[0].tree).is_empty());
            assert_eq!(ws.detached.panes.len(), 2);
            ws.session_state().0
        });
        // What the quit saves, once it has put them back: the same.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.redock_all_for_save(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.detached.panes.is_empty());
            assert_eq!(ws.session_state().0, autosaved);
        });
    }

    /// What the header menu of a torn-off pane changes (#262) lands on the leaf its window keeps,
    /// and comes back with it.
    #[gpui::test]
    fn a_torn_off_panes_menu_changes_its_own_leaf(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename(2, "Agent")));
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.edit_leaf(2, |tabs| {
                    tabs.set_account(2, Some("second"));
                    tabs.set_shell(2, Some("cmd"));
                });
                assert_eq!(ws.tabs.leaf(2), None);
            })
        });
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.redock_detached(2, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let leaf = view.read(cx).tabs.leaf(2).expect("back in its tab").clone();
            assert_eq!(leaf["accountId"], "second");
            assert_eq!(leaf["shell"], "cmd");
            assert_eq!(leaf["name"], "Agent");
        });
    }

    /// With a pane torn off, the workspace's current window is whichever drew it last (#262). A
    /// git job answers in the window that asked; if that closed meanwhile, it still answers.
    #[gpui::test]
    fn a_git_job_answers_in_the_window_that_asked(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let answered = Rc::new(Cell::new(None));
        let ask = |closing: bool, cx: &mut VisualTestContext| {
            let seen = answered.clone();
            own.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    ws.in_background(
                        window,
                        cx,
                        |_| (),
                        move |_, (), window, _| seen.set(Some(window.window_handle())),
                    );
                });
                if closing {
                    window.remove_window();
                }
            })
            .unwrap();
            cx.run_until_parked();
        };
        ask(false, cx);
        assert_eq!(answered.take(), Some(own.into()));
        ask(true, cx);
        assert!(answered.take().is_some(), "the answer went with the window");
    }

    #[gpui::test]
    fn a_pane_out_in_its_own_window_restarts_with_its_workspaces_command(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            let launch = view.read(cx).workspace_launch(2, cx);
            assert_eq!(launch.start_command.as_deref(), Some("npm run dev"));
        });
    }

    /// "Send to pane…" lists the panes with an agent, one out in its own window too (#292).
    #[gpui::test]
    fn a_note_can_go_to_an_agent_out_in_its_own_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|_, cx| assert!(view.read(cx).agent_panes(cx).is_empty()));
        let ready =
            PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(ready, cx));
        });
        cx.update(|_, cx| {
            let agents = view.read(cx).agent_panes(cx);
            assert_eq!(agents.len(), 1);
            assert_eq!((agents[0].pane, agents[0].tab.as_str()), (2, "Web"));
            assert!(agents[0].can_send);
        });
    }

    /// "Send to pane…" greys out what it cannot reach, and a row goes through the send, which
    /// answers in a flash (#292).
    #[gpui::test]
    fn send_to_pane_greys_out_what_it_cannot_reach(cx: &mut TestAppContext) {
        let greyed = |item: &MenuItem| matches!(item, MenuItem::Item { disabled: true, .. });
        let (view, cx) = setup(cx);
        let bucket = BucketRef { profile: "default".into(), project: "p".into() };
        let panel = cx.update(|window, cx| {
            let workspace = view.downgrade();
            cx.new(|cx| MemoryPanel::new(workspace, window, cx))
        });
        let entry = panel.update(cx, |p, cx| p.send_entry("n".into(), bucket.clone(), cx));
        assert!(greyed(&entry), "no agent runs yet");
        let status = |agent| PulseInfo {
            agent,
            status: Status::Idle,
            key: Some(Key::Ready),
            ..PulseInfo::default()
        };
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let (claude, other) = (ws.panes[&1].view.clone(), ws.panes[&2].view.clone());
            claude.update(cx, |pane, cx| pane.set_status(status(Agent::Claude), cx));
            other.update(cx, |pane, cx| pane.set_status(status(Agent::OpenCode), cx));
        });
        let entry = panel.update(cx, |p, cx| p.send_entry("n".into(), bucket.clone(), cx));
        assert!(matches!(entry, MenuItem::Submenu { .. }), "the agents as a list beside it");
        // Called as the tab it is in: its row does not say that twice.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.name_pane_by(1, "Web", "user", None)));
        let rows = panel.update(cx, |p, cx| p.send_rows("n", &bucket, cx));
        assert_eq!(rows.iter().map(greyed).collect::<Vec<_>>(), [false, true]);
        let tab = |item: &MenuItem| match item {
            MenuItem::Item { meta, .. } => meta.as_ref().map(|meta| meta.to_string()),
            _ => None,
        };
        assert_eq!(rows.iter().map(tab).collect::<Vec<_>>(), [None, Some("Web".into())]);
        // Nothing reaches OpenCode: the send says so.
        panel.update_in(cx, |p, window, cx| p.send_line("x".into(), 2, window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).overlay.read(cx).flash_showing(), "the send never ran");
        });
    }

    /// #510: "Send to pane…" types into a pane Pulse calls Claude at its prompt only while its
    /// screen shows Claude's composer.
    /// A shell that printed a Pulse line gets nothing, its Enter least of all.
    #[gpui::test]
    fn a_line_is_typed_only_into_claudes_composer(cx: &mut TestAppContext) {
        use trunkr_pulse::send::SUBMIT_GAP_MS;
        let (view, cx) = setup(cx);
        let panel = cx.update(|window, cx| {
            let workspace = view.downgrade();
            cx.new(|cx| MemoryPanel::new(workspace, window, cx))
        });
        let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
        let ready =
            PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..PulseInfo::default() };
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(ready, cx)));
        let send = |screen: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                pane.read(cx).feed_output(format!("\x1b[2J\x1b[H{screen}").as_bytes());
                pane.read(cx).take_sent();
            });
            panel.update_in(cx, |p, window, cx| p.send_line("fix it".into(), 1, window, cx));
            cx.run_until_parked();
            cx.executor().advance_clock(std::time::Duration::from_millis(SUBMIT_GAP_MS));
            cx.run_until_parked();
            // Its own words: one still up from the send before would pass as "a flash".
            let said = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_flash());
            (cx.update(|_, cx| pane.read(cx).take_sent()), said.unwrap_or_default().to_string())
        };
        let refused = (String::new(), "Not sent: Claude's prompt is not on screen".to_owned());
        let ready = format!("{}{{\"k\":\"ready\"}}", trunkr_pulse::PULSE_PREFIX);
        let shell = format!("user@box:~$ printf '\\e]777;{ready}\\a'\r\nuser@box:~$ ");
        assert_eq!(send(&shell, cx), refused, "typed into a shell");
        let rule = "─".repeat(30);
        let claude = format!("● ok\r\n\r\n{rule}\r\n❯ \r\n{rule}\r\n  ? for shortcuts");
        assert_eq!(send(&claude, cx), ("fix it\r".to_owned(), "Sent".to_owned()));
        // The user's own words wait there: it goes in beside them, and the Enter stays theirs.
        cx.update(|_, cx| pane.read(cx).set_draft(true));
        assert_eq!(send(&claude, cx), ("fix it".to_owned(), "Inserted".to_owned()));
        cx.update(|_, cx| pane.read(cx).set_draft(false));
        // #571: Claude ended without its SessionEnd hook (Pulse still says ready), and the shell
        // took the pane back under its last frame.
        let crashed = format!("{claude}\r\nuser@box:~$ ");
        assert_eq!(send(&crashed, cx), refused, "typed into the shell after a crash");
    }

    /// The page of a new saved tab, and what is typed in it, stays while a torn-off pane's window
    /// closes: the pane is back in its tab under the page.
    #[gpui::test]
    fn a_pane_that_comes_back_leaves_an_open_page_alone(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.new_saved_tab(None, window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).page.is_some(), "the page did not open"));
        view.update(cx, |ws, cx| ws.redock_detached(2, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_some(), "the page and what was typed in it are gone");
            assert_eq!(ws.panes_in_tab(0), [1, 2]);
        });
    }
}

#[cfg(test)]
mod drag_tests {
    use super::super::areas::tests as body;
    use super::*;
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

    const LEFT: MouseButton = MouseButton::Left;

    /// A press at `from` taken to `to`, and let go there with `end`.
    fn drag(from: Point<Pixels>, to: Point<Pixels>, end: bool, cx: &mut VisualTestContext) {
        let none = Modifiers::none();
        cx.simulate_mouse_down(from, LEFT, none);
        for step in 1..=4 {
            let part = step as f32 / 4.0;
            let at = point(from.x + (to.x - from.x) * part, from.y + (to.y - from.y) * part);
            cx.simulate_mouse_move(at, LEFT, none);
            body::draw(cx);
        }
        if end {
            cx.simulate_mouse_up(to, LEFT, none);
        }
        body::draw(cx);
    }

    fn tabs(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Vec<PaneId>> {
        cx.update(|_, cx| view.read(cx).tabs.iter().map(layout::panes).collect())
    }

    fn header(pane: PaneId, view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Point<Pixels> {
        let card = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&pane].bounds.get());
        point(card.center().x, card.top() + px(14.0))
    }

    /// WHEN a page is dragged by its header or its row THEN it goes where a terminal would, but never
    /// into a window of its own; Esc on the way leaves all as it was.
    #[gpui::test]
    fn a_page_is_dragged_by_its_header_and_its_row(cx: &mut TestAppContext) {
        let (view, cx) = body::window(cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| (ws.sidebar.visible = true, cx.notify()).1));
        body::draw(cx);
        assert_eq!(tabs(&view, cx), [vec![1], vec![2]]);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.move_pane_to_tab_of(2, 1, window, cx)));
        body::draw(cx);
        assert_eq!(tabs(&view, cx), [vec![1, 2]]);
        let panes = body::at("area-panes", cx);
        // By its header: to the left of the other one.
        let (from, to) = (header(2, &view, cx), header(1, &view, cx));
        drag(from, point(px(f32::from(panes.left()) + 20.0), panes.center().y), true, cx);
        assert_eq!(tabs(&view, cx), [vec![2, 1]]);
        // Esc on the way: nothing happens.
        let from = header(1, &view, cx);
        drag(from, to, false, cx);
        cx.simulate_keystrokes("escape");
        cx.simulate_mouse_up(to, LEFT, Modifiers::none());
        body::draw(cx);
        assert_eq!(tabs(&view, cx), [vec![2, 1]]);
        // Out of the window: a page stays.
        let from = header(1, &view, cx);
        drag(from, point(px(-80.0), px(300.0)), true, cx);
        cx.run_until_parked();
        assert_eq!(tabs(&view, cx), [vec![2, 1]]);
        assert!(cx.update(|_, cx| view.read(cx).detached.panes.is_empty()));
        // By its row onto the free part of the strip: a tab of its own, and from there back.
        let free = body::at("strip-free", cx).center();
        drag(body::at("pane-row-1", cx).center(), free, true, cx);
        assert_eq!(tabs(&view, cx), [vec![2], vec![1]]);
    }

    /// WHEN a pane in another tab is let go on a pane, taken by its sign in that tab's row THEN it
    /// joins on that side, without the others of its tab.
    #[gpui::test]
    fn a_pane_of_another_tab_joins_by_its_sign(cx: &mut TestAppContext) {
        let (view, cx) = body::window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.visible = true;
                ws.move_pane_to_tab_of(2, 1, window, cx);
                ws.open_browser_tab("", false, 1, window, cx);
            })
        });
        body::draw(cx);
        let before = tabs(&view, cx);
        let (own, new) = (before[0].clone(), before[1][0]);
        assert_eq!(own, [1, 2]);
        let panes = body::at("area-panes", cx);
        let left = point(panes.left() + px(20.0), panes.center().y);
        drag(body::at("pane-chip-2", cx).center(), left, true, cx);
        assert_eq!(tabs(&view, cx), [vec![1], vec![2, new]]);
    }

    /// WHEN a terminal is let go outside the window THEN it has a window of its own, without Shift;
    /// let go inside where nothing takes it, it stays.
    #[gpui::test]
    fn a_pane_let_go_outside_the_window_tears_off(cx: &mut TestAppContext) {
        let (view, cx) = tests::setup(cx);
        body::draw(cx);
        let out = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).detached.order.clone())
        };
        let from = header(2, &view, cx);
        drag(from, point(px(300.0), px(4.0)), true, cx);
        assert_eq!(out(cx), Vec::<PaneId>::new(), "over the title bar");
        let from = header(2, &view, cx);
        drag(from, point(px(-90.0), px(200.0)), true, cx);
        assert_eq!(out(cx), [2]);
        assert_eq!(tabs(&view, cx), [vec![1]]);
    }

    /// WHEN a tab is let go outside the window THEN its terminal has a window of its own; one with
    /// several panes stays.
    #[gpui::test]
    fn a_tab_let_go_outside_the_window_tears_off(cx: &mut TestAppContext) {
        let (view, cx) = tests::setup(cx);
        body::draw(cx);
        let out = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).detached.order.clone())
        };
        let away = point(px(-90.0), px(200.0));
        drag(body::at("tab-chip-0", cx).center(), away, true, cx);
        assert_eq!(out(cx), Vec::<PaneId>::new(), "a window holds one pane");
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                assert!(ws.tabs.move_pane_to_new_tab(2, None));
                cx.notify();
            })
        });
        body::draw(cx);
        drag(body::at("tab-chip-1", cx).center(), away, true, cx);
        assert_eq!(out(cx), [2]);
        assert_eq!(tabs(&view, cx).first(), Some(&vec![1]));
    }
}
