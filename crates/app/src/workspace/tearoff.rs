//! A pane in its own GPUI window (#31). The workspace keeps owning the live terminal and all of
//! its status; this module only removes its leaf from the tab while the second window renders the
//! same `TerminalView` entity, then puts that leaf back when the window closes.

use std::borrow::Cow;
use std::collections::HashMap;

use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, ClickEvent, Context, Entity, FocusHandle, FontWeight,
    Pixels, Point, Render, StyleRefinement, WeakEntity, Window, WindowBounds, WindowControlArea,
    WindowHandle, WindowOptions, div, point, prelude::*, px, relative, size,
};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::layout::{self, PaneId, TabKey, Tabs};
use manifold_core::tearoff::{
    DragEnd, Origin, PANE_WINDOW_MIN, origin, pane_window_bounds, should_tear_off, window_title,
};
use manifold_core::tree::Node;
use manifold_ui::{OverlayHost, chrome, hsla, ui_font};

use super::Workspace;
use super::card::{FOLDER_GIVES_WAY, header_button, header_group, header_part};
use super::ssh_exit::{EndedLook, render_ssh_ended};
use crate::config::AppConfig;
use crate::icons::{self, icon};
use crate::window_chrome;

/// What a tab says while its every pane is in a window of its own (#1187).
pub(super) const ALL_OUT: &str = "This tab's pane is in its own window";
/// [`ALL_OUT`] for more than one: Show and Bring back act on the first.
pub(super) const ALL_OUT_MANY: &str = "This tab's panes are in their own windows";

/// A pane-header drag from its first move through the frame after its release.
pub(super) struct HeaderDrag {
    pane: PaneId,
    shift: bool,
    taken: bool,
    at: Point<Pixels>,
}

/// The panes living in their own OS window. Their live terminals stay in `Workspace::panes`.
#[derive(Default)]
pub(super) struct Detached {
    pub(super) panes: HashMap<PaneId, DetachedPane>,
    /// The same panes in the order they left, for their sidebar rows and final redock.
    order: Vec<PaneId>,
}

/// A pane outside every tab tree. Its `TerminalView` remains in `Workspace::panes`.
pub(super) struct DetachedPane {
    pub(super) tab: TabKey,
    pub(super) leaf: Node,
    pub(super) origin: Origin,
    pub(super) window: WindowHandle<PaneWindow>,
}

/// Root view of a torn-off pane's window.
pub(super) struct PaneWindow {
    workspace: WeakEntity<Workspace>,
    pane: PaneId,
    /// The pane's view now: a restart (an SSH reconnect, an account switch) makes a new one.
    terminal: Entity<crate::pane::TerminalView>,
    /// What the overlay says while its ssh has ended.
    ended: Option<EndedLook>,
    name: String,
    origin: Origin,
    place: String,
    overlay: Entity<OverlayHost>,
    /// Past the first frame, which `open_window` draws inside the workspace's own update: from
    /// then on the header reads the workspace for the parts it shares with the pane's header.
    ready: bool,
}

/// What a torn-off pane's title bar shows of its pane, read from the workspace as it draws.
pub(super) struct DetachedHeader {
    kind: &'static [u8],
    colour: Option<Rgba>,
    /// Its folder; none on an SSH pane, whose target is on its connection chip.
    place: Option<String>,
    /// The git tag, the agent's box and the status, as the pane's header has them.
    parts: Vec<AnyElement>,
    /// The status's dot, which never goes.
    dot: Option<AnyElement>,
}

struct PaneWindowInit {
    terminal: Entity<crate::pane::TerminalView>,
    ended: Option<EndedLook>,
    name: String,
    origin: Origin,
    place: String,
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
        // The pane's header is the title bar, its line under it included (`render_header`).
        let bar = window_chrome::TITLE_BAR_HEIGHT + 1.0;
        overlay.update(cx, |host, _| {
            host.set_root_focus(init.root_focus);
            host.set_title_bar(bar);
        });
        let close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = close.update(cx, |workspace, cx| workspace.redock_detached(pane, cx));
            true
        });
        if let Some(workspace) = workspace.upgrade() {
            cx.observe_in(&workspace, window, Self::follow).detach();
        }
        cx.defer_in(window, |this, _, cx| {
            this.ready = true;
            cx.notify();
        });
        Self {
            workspace,
            pane,
            terminal: init.terminal,
            ended: init.ended,
            name: init.name,
            origin: init.origin,
            place: init.place,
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
        // The title bar shows the pane's git tag and status, which change with the workspace.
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
        let (name, origin) = self.names(cx);
        // The taskbar and Alt+Tab show it too.
        window.set_window_title(&window_title(&name, Some(&origin)));
        let t = *chrome(cx);
        let pane = self.pane;
        let shared = self
            .workspace
            .upgrade()
            .filter(|_| self.ready)
            .and_then(|ws| ws.update(cx, |ws, cx| ws.detached_header(pane, &t, cx)));
        let header = self.render_header(shared, (name, origin.label), &t, cx);
        let workspace = self.workspace.clone();
        let ended =
            self.ended.clone().map(|look| render_ssh_ended(look, self.pane, workspace, &t, cx));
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
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .bg(hsla(t.bg))
                    .child(self.terminal.clone().cached(StyleRefinement::default().size_full()))
                    .children(ended),
            );
        manifold_ui::window_root(content, &self.overlay)
            // The way back to Graphite (#815) works here as in the main window.
            .capture_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if super::apply::is_way_back(e) {
                    if let Some(ws) = this.workspace.upgrade() {
                        ws.update(cx, |ws, cx| ws.way_back(cx));
                        manifold_ui::toast(window, cx, super::apply::WAY_BACK_SAID);
                    }
                    cx.stop_propagation();
                }
            }))
            .children(window_chrome::window_buttons(window, &t))
            .into_any_element()
    }
}

/// How readily what is right of the name (its folder, git tag, agent and status) gives way: long
/// before the name.
const PARTS_GIVE_WAY: f32 = 1e12;

impl PaneWindow {
    /// Its name and where it came from, as screenshot mode names them (#762).
    fn names(&self, cx: &App) -> (String, Origin) {
        super::screenshot::torn_off(&self.name, &self.origin, self.pane, cx)
    }

    /// The pane's header as the window's title bar (`body.pane-window .pane-header`): it moves
    /// the window, a line in the session colour under it. Where the pane came from leads, as an
    /// outlined chip; then its name, git tag and folder, and at the right its agent, its status and
    /// ⋯. Its maximize and close go: the window's own buttons do that.
    fn render_header(
        &self,
        shared: Option<DetachedHeader>,
        (name, from): (String, String),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let frame = crate::theme::frame(cx);
        let (kind, colour, place, parts, dot) = match shared {
            Some(h) => (h.kind, h.colour, h.place, h.parts, h.dot),
            None => {
                // A folder or a host: as screenshot mode shows a plain tab's title (#944).
                let place = (!super::screenshot::hides_any(cx)).then(|| self.place.clone());
                (icons::SHELL, None, place, Vec::new(), None)
            }
        };
        let line = colour.unwrap_or(t.accent);
        let origin = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.0))
            .max_w(relative(0.4))
            .px(px(7.0))
            .rounded(manifold_ui::rpx(8.0))
            .border_1()
            .border_color(hsla(line))
            .text_size(px(frame.status_font))
            .text_color(hsla(t.text_dim))
            .whitespace_nowrap()
            .overflow_hidden()
            .child(div().flex_none().text_color(hsla(line)).child("\u{25a6}"))
            .child(manifold_ui::cut_text("tearoff-origin", from));
        let workspace = self.workspace.clone();
        let pane = self.pane;
        let more = header_button(("more", pane), icons::MORE, "More", true, &frame, t)
            .debug_selector(|| "tearoff-more".into())
            .occlude()
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .on_click(move |event: &ClickEvent, window, cx| {
                let at = event.position();
                let _ = workspace.update(cx, |ws, cx| ws.open_header_menu(pane, at, window, cx));
            });
        window_chrome::drag_bar(t, window_chrome::TITLE_BAR_HEIGHT + 1.0, 10.0)
            .gap(px(6.0))
            .border_b_1()
            .border_color(hsla(line))
            .text_size(px(frame.font))
            .text_color(hsla(t.text))
            // The kind, the origin and the name move the window themselves (#965): in a narrow
            // window the folder and the spare room are gone, and these are what is left to grab.
            .child(
                icon(kind, 14.0)
                    .text_color(hsla(colour.unwrap_or(t.text_faint)))
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(origin.window_control_area(WindowControlArea::Drag))
            .child(
                div()
                    .flex()
                    .min_w(px(0.0))
                    .debug_selector(|| "tearoff-name".into())
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        manifold_ui::cut_text("tearoff-name", name)
                            .font_weight(FontWeight::SEMIBOLD)
                            .max_w(px(180.0)),
                    ),
            )
            // Everything right of the name in one box, so it gives way in the pane header's order
            // (#835): the status's words to their start, the folder, the agent's box, the words,
            // the state, the git tag; then the name. It blocks the window's move, as its parts
            // are clicked, but for the folder and the room before the status.
            .child(
                div()
                    .flex()
                    .flex_grow(1.0)
                    .flex_shrink(PARTS_GIVE_WAY)
                    .min_w(px(0.0))
                    .items_center()
                    .overflow_hidden()
                    .occlude()
                    .debug_selector(|| "tearoff-parts".into())
                    .child(
                        header_group(FOLDER_GIVES_WAY, &frame)
                            .window_control_area(WindowControlArea::Drag)
                            .children(place.map(|place| {
                                header_part(&frame)
                                    .debug_selector(|| "tearoff-folder".into())
                                    .ml(px(0.0))
                                    .text_size(px(frame.status_font))
                                    .text_color(hsla(t.text_faint))
                                    .child(place)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .children(parts),
            )
            // The status's dot and ⋯ never give way.
            .children(dot.map(|dot| div().flex_none().child(dot)))
            .child(more)
    }
}

impl Workspace {
    /// What pane `pane`'s window shows in its title bar of the pane's own header: its kind and
    /// colour, its folder, and its git tag, agent and status, which act on this workspace.
    pub(super) fn detached_header(
        &self,
        pane: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<DetachedHeader> {
        self.panes.get(&pane)?;
        let frame = crate::theme::frame(cx);
        let info = self.pulse_of(pane, cx);
        let mut parts: Vec<AnyElement> = Vec::new();
        parts.extend(self.render_git_tag(pane, &frame, t, cx));
        parts.extend(self.render_agent(pane, info.as_ref(), &frame, t, cx));
        let mut status = self.render_status(pane, info.as_ref(), &frame, t, cx);
        // Its last is the dot, which stays out of what gives way.
        let dot = status.pop();
        parts.extend(status);
        Some(DetachedHeader {
            kind: icons::agent_icon(info.as_ref()).unwrap_or(icons::SHELL),
            colour: self.session_colour(pane),
            // An SSH pane's target is on its connection chip.
            place: self.shown_folder(pane, cx),
            parts,
            dot,
        })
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

    /// A sidebar pane row's right-click (#578): the pane's own menu, its tab brought up and the
    /// pane made active first, as the rows act on the active pane; a torn-off pane's as it is.
    pub(super) fn open_pane_row_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.detached.panes.contains_key(&pane) {
            self.select_tab_of(pane, window, cx);
            // Behind another one's maximize it would act unseen: the layout comes back (#610).
            if self.maximized_in_tab().is_some_and(|m| m != pane) {
                self.restore();
            }
            self.activate(pane, window, cx);
        }
        self.open_header_menu(pane, at, window, cx);
    }

    pub(super) fn start_header_drag(
        &mut self,
        pane: PaneId,
        window: &Window,
        _: &mut Context<Self>,
    ) {
        self.drags.header = Some(HeaderDrag {
            pane,
            shift: window.modifiers().shift,
            taken: false,
            at: window.mouse_position(),
        });
    }

    pub(super) fn move_header_drag(&mut self, at: Point<Pixels>, shift: bool) {
        if let Some(drag) = self.drags.header.as_mut() {
            drag.at = at;
            drag.shift |= shift;
        }
    }

    pub(super) fn take_header_drop(&mut self, pane: PaneId) {
        if let Some(drag) = self.drags.header.as_mut().filter(|drag| drag.pane == pane) {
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
        }) else {
            return;
        };
        cx.defer_in(window, move |workspace, window, cx| {
            workspace.tear_off(drag.pane, point(px(at.0), px(at.1)), window, cx);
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
        // A block's pane (#940): the Office and SFTP go into windows of their own, the rest stays.
        if self.is_block(pane) {
            return self.tear_off_block(pane, window, cx);
        }
        let Some(index) = self.tabs.tab_of(pane) else { return };
        let Some(tab) = self.tabs.tab(index).cloned() else { return };
        let root = tab
            .open_root
            .as_deref()
            .or_else(|| self.panes.get(&pane)?.cwd.to_str())
            .unwrap_or_default()
            .to_owned();
        let Some((tab_key, detached)) = self.tabs.detach_pane(pane, self.active, &root) else {
            return;
        };
        self.maximized.remove(&pane);
        self.end_rename_of(pane);
        if let Some((_, selected)) = detached.rest.as_ref()
            && let Some(selected) = layout::pane_of(selected)
        {
            self.active = selected;
        }

        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let origin = config.map_or_else(
            || Origin { label: tab.title.clone(), kind: manifold_core::tearoff::OriginKind::Tab },
            |config| origin(config, &tab.title, tab.workspace_id.as_deref()),
        );
        let name = detached
            .leaf
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Terminal")
            .to_owned();
        let parent = window.window_bounds().get_bounds().origin;
        let screen = (f32::from(parent.x + at.x), f32::from(parent.y + at.y));
        let measured =
            self.drags.pane_bounds.get(&pane).map(|s| s.bounds.get().size).unwrap_or_default();
        let bounds = pane_window_bounds(screen, (measured.width.into(), measured.height.into()));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(bounds.0), px(bounds.1)),
                size(px(bounds.2), px(bounds.3)),
            ))),
            titlebar: Some(window_chrome::titlebar({
                let (name, from) = super::screenshot::torn_off(&name, &origin, pane, cx);
                window_title(&name, Some(&from))
            })),
            window_min_size: Some(size(px(PANE_WINDOW_MIN.width), px(PANE_WINDOW_MIN.height))),
            app_id: crate::linux_app_id(),
            ..Default::default()
        };
        let workspace = cx.weak_entity();
        let Some((terminal, place)) = self.panes.get(&pane).map(|pane| {
            let place = pane.ssh_label.clone().unwrap_or_else(|| {
                pane.cwd.file_name().unwrap_or(pane.cwd.as_os_str()).to_string_lossy().into_owned()
            });
            (pane.view.clone(), place)
        }) else {
            let active = detached.rest.as_ref().and_then(|(_, selected)| layout::pane_of(selected));
            self.tabs.attach_pane(tab_key, active, &detached.leaf);
            cx.notify();
            return;
        };
        let root_focus = terminal.read(cx).focus_handle().clone();
        let ended = self.ssh_ended_look(pane);
        let opened = cx.open_window(options, {
            let workspace = workspace.clone();
            let origin = origin.clone();
            move |window, cx| {
                cx.new(|cx| {
                    let init = PaneWindowInit { terminal, ended, name, origin, place, root_focus };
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
        self.detached.panes.insert(
            pane,
            DetachedPane { tab: tab_key, leaf: detached.leaf, origin, window: handle },
        );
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

    /// A child window is closing: put its pane back into the same still-open tab.
    pub(super) fn redock_detached(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(detached) = self.detached.panes.remove(&pane) else { return };
        self.detached.order.retain(|&candidate| candidate != pane);
        let active = self
            .tabs
            .index_of_key(detached.tab)
            .and_then(|index| self.tabs.tab(index))
            .and_then(|tab| self.last_active(&tab.tree));
        if self.tabs.attach_pane(detached.tab, active, &detached.leaf).is_none() {
            self.dispose_detached_pane(pane);
            cx.notify();
            return;
        }
        self.active = pane;
        let workspace = cx.weak_entity();
        let main = self.main_window;
        let _ = main.update(cx, move |_, window, cx| {
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.bind_pane_events(pane, window, cx);
                    workspace.activate(pane, window, cx);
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
    /// that says so, Show to bring that window to the front and Bring back to dock it again.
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
        let pane = *out.first()?;
        let show = manifold_ui::Button::new("all-out-show", "Show").on_press(cx.listener(
            move |this, _: &manifold_ui::Pressed, _, cx| {
                this.focus_detached(pane, cx);
            },
        ));
        let back = manifold_ui::Button::new("all-out-back", "Bring back").on_press(
            cx.listener(move |this, _: &manifold_ui::Pressed, _, cx| this.bring_back(pane, cx)),
        );
        let said = if out.len() > 1 { ALL_OUT_MANY } else { ALL_OUT };
        let line = div().text_color(hsla(t.text_dim)).child(said);
        let el = div()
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

    /// `pane`, new in a tab, active. A menu in a torn-off window opened it: the main window comes
    /// forward with it, or the keyboard would go to a pane that window does not hold.
    pub(super) fn activate_in_main(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    /// The window `pane` is in now: its own while torn off, else the main one.
    pub(super) fn window_of(&self, pane: PaneId) -> AnyWindowHandle {
        self.detached.panes.get(&pane).map_or(self.main_window, |detached| detached.window.into())
    }

    /// A torn-off pane closed for good: Home once no tab is left, else the active tab's pane, in
    /// the main window (`window`).
    pub(super) fn after_detached_close(
        &mut self,
        none_left: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if none_left {
            self.show_home(window, cx);
        } else {
            self.activate_in_tab(window, cx);
        }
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
        self.dispose_detached_pane(pane);
    }

    fn dispose_detached_pane(&mut self, pane: PaneId) {
        self.tabs.forget_torn_off(pane);
        self.forget_pane(pane);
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
        let mut tabs = self.tabs.clone();
        let attached = self.attach_detached(&mut tabs);
        self.tabs = tabs;
        self.detached.order.clear();
        for (pane, back) in attached {
            let Some(detached) = self.detached.panes.remove(&pane) else { continue };
            if !back {
                self.dispose_detached_pane(pane);
            }
            let _ = detached.window.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Tab/workspace renames follow a pane that is out, in both its chip and OS title.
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
                || Origin {
                    label: tab.title.clone(),
                    kind: manifold_core::tearoff::OriginKind::Tab,
                },
                |config| origin(config, &tab.title, tab.workspace_id.as_deref()),
            );
            if detached.origin == next {
                continue;
            }
            detached.origin = next.clone();
            changed.push((detached.window, next));
        }
        for (handle, next) in changed {
            let _ = handle.update(cx, move |pane_window, window, cx| {
                pane_window.origin = next;
                let (name, from) = pane_window.names(cx);
                window.set_window_title(&window_title(&name, Some(&from)));
                window.refresh();
            });
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::pane::Shell;
    use crate::workspace::memory::MemoryPanel;
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;
    use manifold_pulse::memory::BucketRef;
    use manifold_pulse::{Agent, Key, PulseInfo, Status};
    use manifold_ui::MenuItem;
    use serde_json::json;
    use std::cell::Cell;
    use std::rc::Rc;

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
        let mut file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        file.config.insert(
            "workspaces".into(),
            json!([{"id":"web", "name":"Web", "rootCwd":"/web", "startCommand":"npm run dev",
                    "grid":{"rows":1,"cols":2}}]),
        );
        file.config.insert("claudeAccounts".into(), accounts);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=2).map(|id| (id, PaneLaunch::default())).collect();
            let mut tabs = Tabs::new(&ids, 1);
            tabs.rename_tab(0, "Web");
            tabs.set_workspace(0, Some(("web".into(), "/web".into())));
            // Panes whose shells never started: a torn-off window needs a view, not a shell.
            let shells = ids
                .into_iter()
                .map(|(id, launch)| {
                    let none = || "none".to_owned();
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        manifold_core::theme_file::Palette::builtin(ThemeId::default()),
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
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_pane_row_menu(2, at, window, cx)));
        cx.run_until_parked();
        alone(cx, "its row's menu");
        // #608: its header's chips, out in its own window.
        let chip = Workspace::open_connection_menu;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.press_tag(2, at, chip, window, cx)));
        cx.run_until_parked();
        alone(cx, "its connection chip");
        // #610: its git tag, and a model picked in its model menu.
        let git = Workspace::open_git_menu;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.press_tag(2, at, git, window, cx)));
        cx.run_until_parked();
        alone(cx, "its git tag");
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

    /// #610: the row menu of a pane hidden behind a maximized one brings the layout back first,
    /// so the pane its rows act on is on screen; the maximized pane's own row keeps it maximized.
    #[gpui::test]
    fn a_row_menu_behind_a_maximized_pane_restores_the_layout(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let at = point(px(10.), px(10.));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.maximized.insert(1);
                ws.open_pane_row_menu(1, at, window, cx);
                assert!(ws.maximized.contains(&1), "its own row undid its maximize");
                ws.open_pane_row_menu(2, at, window, cx);
                assert!(!ws.maximized.contains(&1), "pane 2 stayed hidden behind pane 1");
                assert_eq!(ws.active, 2);
            })
        });
    }

    /// #612: "Claude account settings", picked in a torn-off pane's menu, opens Settings on
    /// Claude accounts in the main window, where Settings draws.
    #[gpui::test]
    fn claude_account_settings_from_a_torn_off_pane_opens_in_the_main_window(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup_with(cx, json!([{"id": "w", "name": "Work", "kind": "login"}]));
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let open = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.account_list(2, cx).into_iter().find_map(|i| match i {
                    MenuItem::Item { label, on_select, .. }
                        if label.as_ref() == "Claude account settings" =>
                    {
                        Some(on_select)
                    }
                    _ => None,
                })
            })
        });
        let open = open.expect("no Claude account settings row out there");
        own.update(cx, |_, window, cx| open(window, cx)).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let (panel, _) = ws.open.settings.as_ref().expect("Settings did not open");
            assert_eq!(panel.read(cx).cat, super::super::settings::Cat::Claude);
        });
    }

    /// #815: the way back to Graphite works from a torn-off pane's window too.
    #[gpui::test]
    fn the_way_back_works_in_a_torn_off_window(cx: &mut TestAppContext) {
        use manifold_core::theme_file::Palette;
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

    /// #675: ⋯ in a torn-off window's header, its title bar, hangs its menu below the bar, clear
    /// of the window buttons; the chips there take the same way (`OverlayHost::set_title_bar`).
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
        let bar = px(window_chrome::TITLE_BAR_HEIGHT + 1.0);
        assert!(menu.top() >= bar, "over the title bar: {menu:?}");
        assert!(menu.top() <= bar + px(8.0), "away from the bar: {menu:?}");
        assert!((menu.right() - more.right()).abs() <= px(0.5), "not on ⋯'s right edge: {menu:?}");
    }

    /// #835: WHEN a torn-off pane's window narrows THEN its bar gives way as the pane's own header
    /// does: the status's words are cut first, then the folder goes, and the state outlasts them;
    /// the name stays whole while the state shows. With room all of it shows.
    #[gpui::test]
    fn a_narrow_torn_off_window_keeps_the_state_longest(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let asking = PulseInfo {
            status: Status::Waiting,
            needs_approval: true,
            label: "x".into(),
            detail: Some("Delete 3 files in the build folders?".into()),
            ..Default::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(asking, cx));
        });
        cx.run_until_parked();
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        let mut win = VisualTestContext::from_window(own.into(), &cx.cx);
        let at_width = |w: f32, win: &mut VisualTestContext| {
            win.simulate_resize(size(px(w), px(400.0)));
            win.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            win.run_until_parked();
        };
        let width = |what: &str, win: &mut VisualTestContext| {
            win.debug_bounds(what.to_owned().leak()).map_or(px(0.0), |b| b.size.width)
        };
        // On the bar's line: a part that gave way wrapped onto the line its box hides.
        let shown = |what: &str, win: &mut VisualTestContext| {
            let line = win.debug_bounds("tearoff-name").expect("the name").center().y;
            let at = win.debug_bounds(what.to_owned().leak());
            at.is_some_and(|b| b.size.width > px(0.5) && (b.center().y - line).abs() < px(3.0))
        };
        let (state, rest, folder) = ("pane-status-badge-2", "pane-status-rest-2", "tearoff-folder");

        at_width(3000.0, &mut win);
        let whole = width(rest, &mut win);
        let name = width("tearoff-name", &mut win);
        assert!(whole > px(120.0), "the status's words are not whole: {whole:?}");
        assert!(shown(state, &mut win) && shown(folder, &mut win), "wide: not all of it");

        let floor = px(super::super::pulse::STATUS_REST_MIN);
        let (mut cut, mut without_folder) = (false, false);
        for w in (200..3000).rev().step_by(20) {
            at_width(w as f32, &mut win);
            let now = width(rest, &mut win);
            if !shown(state, &mut win) {
                assert!(!shown(folder, &mut win), "at {w} px the state went before the folder");
                assert!(now < px(0.5), "at {w} px the state went before the words: {now:?}");
                continue;
            }
            let named = width("tearoff-name", &mut win);
            assert!((named - name).abs() < px(0.5), "at {w} px the name is cut: {named:?}");
            if shown(folder, &mut win) {
                cut |= now > floor + px(1.0) && now < whole - px(2.0);
            } else {
                without_folder = true;
            }
        }
        assert!(cut, "the words were never cut while the folder showed");
        assert!(without_folder, "the state never showed without the folder");
    }

    /// #965: WHEN a torn-off pane's window is so narrow that its folder and spare room are gone
    /// THEN its name is still on the bar, under no part that takes a click, and a press on it is
    /// left to the window (Windows starts the move only when no handler stops the press); a press
    /// on ⋯ is still its own. WHEN it is wide THEN the folder is free to grab as before.
    #[gpui::test]
    fn a_narrow_torn_off_window_still_moves_by_its_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let asking = PulseInfo {
            status: Status::Waiting,
            needs_approval: true,
            label: "x".into(),
            detail: Some("Delete 3 files in the build folders?".into()),
            ..Default::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(asking, cx));
        });
        cx.run_until_parked();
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
        let line = |win: &mut VisualTestContext| {
            win.debug_bounds("tearoff-name").expect("the name").center().y
        };
        let on_line = |what: &str, win: &mut VisualTestContext| {
            let y = line(win);
            win.debug_bounds(what.to_owned().leak())
                .filter(|b| b.size.width > px(0.5) && (b.center().y - y).abs() < px(3.0))
        };

        // Wide: the folder shows on the bar and a press there is the window's.
        win.simulate_resize(size(px(1200.0), px(400.0)));
        draw(&mut win);
        let folder = on_line("tearoff-folder", &mut win).expect("wide: no folder");
        assert!(press(folder.center(), &mut win), "wide: a press on the folder was kept");

        let min = manifold_core::tearoff::PANE_WINDOW_MIN.width as u32;
        let mut narrow = false;
        // Down to the narrowest the user can make it: below that, Windows' window buttons leave
        // the name no room.
        for w in (min..=900).rev().step_by(20) {
            win.simulate_resize(size(px(w as f32), px(400.0)));
            draw(&mut win);
            if on_line("tearoff-folder", &mut win).is_some() {
                continue;
            }
            narrow = true;
            let name = on_line("tearoff-name", &mut win)
                .unwrap_or_else(|| panic!("at {w} px the name is gone"));
            let parts = win.debug_bounds("tearoff-parts").expect("the parts' box");
            let more = win.debug_bounds("tearoff-more").expect("⋯");
            let at = name.center();
            assert!(!parts.contains(&at) && !more.contains(&at), "at {w} px the name is covered");
            assert!(press(at, &mut win), "at {w} px a press on the name was kept");
            draw(&mut win);
            assert!(!press(more.center(), &mut win), "at {w} px a press on ⋯ went to the window");
            // That press opened ⋯'s menu: Escape closes it again.
            win.simulate_keystrokes("escape");
            draw(&mut win);
        }
        assert!(narrow, "the folder never gave way");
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
            .collect();
        let want = [("Connection".to_string(), None), ("Close pane".to_string(), None)];
        assert_eq!(shown, want, "a torn-off pane's menu");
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
                ws.start_header_drag(2, window, cx);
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
        cx.update(|_, cx| assert_eq!(view.read(cx).close_arm.pane, Some(1)));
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
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.detached.panes.len(), 2, "a pane out in its own window was closed");
            assert_eq!(ws.close_arm.pane, None);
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
            let names: Vec<_> = panes.iter().map(|&p| ws.pane_label(p).to_string()).collect();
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

    /// The names of the "web" workspace's saved panes, in their order.
    fn saved_names(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let web = manifold_core::workspaces::find(config, "web").unwrap();
            let leaves = manifold_core::tree::all_leaf_ids(&web["tree"]);
            let name = |id: &&str| {
                let leaf = manifold_core::tree::find_leaf(&web["tree"], id).unwrap();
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
                ws.split(manifold_core::layout::Dir::Row, window, cx);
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

    /// Ctrl+K lists a pane out in its own window under its tab (#276), and a row goes to its pane.
    #[gpui::test]
    fn the_picker_lists_a_torn_off_pane_and_a_row_goes_to_a_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            let open = view.read(cx).open_panes(cx);
            let listed: Vec<(PaneId, &str)> = open.iter().map(|p| (p.id, p.tab.as_str())).collect();
            assert_eq!(listed, [(1, "Web"), (2, "Web")]);
            assert!(open[0].needs_you.is_none());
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
    /// and comes back with it. Electron's closures ran into a leaf that was gone.
    #[gpui::test]
    fn a_torn_off_panes_menu_changes_its_own_leaf(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename(2, "Agent")));
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.edit_leaf(2, |tabs| {
                    tabs.set_color(2, Some("#d97757"));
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
            assert_eq!(leaf["color"], "#d97757");
            assert_eq!(leaf["accountId"], "second");
            assert_eq!(leaf["shell"], "cmd");
            assert_eq!(leaf["name"], "Agent");
        });
    }

    /// A torn-off pane's git badge has no tab to split (#262): the worktree opens as a tab with
    /// the pane's picks, which takes the keyboard in the main window. It used to start a shell,
    /// drop it and report success.
    #[gpui::test]
    fn a_worktree_from_a_torn_off_pane_opens_as_a_tab(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // One that is there wherever the tests run ($SHELL may be unset).
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().launch.shell = Some(shell.into()))
        });
        tear_off(&view, 2, cx);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        cx.update(|_, cx| cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default())));
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        own.update(cx, |_, window, cx| {
            view.update(cx, |ws, cx| ws.open_worktree(2, &path, false, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 2);
            assert_ne!(ws.active, 2);
            assert_eq!(ws.tabs.tab_of(ws.active), Some(ws.tabs.active_index()));
            let new = ws.panes.get(&ws.active).expect("the new pane was dropped");
            assert!(new.view.read(cx).focus_handle().is_focused(window), "no keyboard in main");
            assert_eq!(new.launch.shell.as_deref(), Some(shell), "its picks went");
        });
        let new = cx.update(|_, cx| view.read(cx).active);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(new, window, cx)));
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

    /// The Worktrees dialog names a torn-off pane as any other: its name and its tab (#262).
    #[gpui::test]
    fn a_torn_off_pane_keeps_its_label_in_the_worktrees_dialog(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename(2, "Agent")));
        tear_off(&view, 2, cx);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).worktree_label(2), "Agent \u{b7} Web");
        });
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

    /// "Send to pane…" greys out what it cannot reach, and a row goes through the office's send,
    /// which answers in a toast (#292).
    #[gpui::test]
    fn send_to_pane_greys_out_what_it_cannot_reach(cx: &mut TestAppContext) {
        let greyed = |item: &MenuItem| matches!(item, MenuItem::Item { disabled: true, .. });
        let (view, cx) = setup(cx);
        let bucket = BucketRef { profile: "default".into(), project: "p".into() };
        let panel = cx.update(|_, cx| {
            let workspace = view.downgrade();
            cx.new(|cx| MemoryPanel::new(workspace, cx))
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
            let (claude, codex) = (ws.panes[&1].view.clone(), ws.panes[&2].view.clone());
            claude.update(cx, |pane, cx| pane.set_status(status(Agent::Claude), cx));
            codex.update(cx, |pane, cx| pane.set_status(status(Agent::Codex), cx));
        });
        let entry = panel.update(cx, |p, cx| p.send_entry("n".into(), bucket.clone(), cx));
        assert!(matches!(entry, MenuItem::Submenu { .. }), "the agents as a list beside it");
        let rows = panel.update(cx, |p, cx| p.send_rows("n", &bucket, cx));
        assert_eq!(rows.iter().map(greyed).collect::<Vec<_>>(), [false, true]);
        // Nothing reaches Codex: the send says so.
        panel.update_in(cx, |p, window, cx| p.send_line("x".into(), 2, window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).overlay.read(cx).toast_showing(), "the send never ran");
        });
    }

    /// #510: "Send to pane…" (and the office's Reply…, Handoff's request: the same send) types
    /// into a pane Pulse calls Claude at its prompt only while its screen shows Claude's composer.
    /// A shell that printed a Pulse line gets nothing, its Enter least of all.
    #[gpui::test]
    fn a_line_is_typed_only_into_claudes_composer(cx: &mut TestAppContext) {
        use manifold_pulse::send::SUBMIT_GAP_MS;
        let (view, cx) = setup(cx);
        let panel = cx.update(|_, cx| {
            let workspace = view.downgrade();
            cx.new(|cx| MemoryPanel::new(workspace, cx))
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
            // The toast's own words: one still up from the send before would pass as "a toast".
            let said = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
            (cx.update(|_, cx| pane.read(cx).take_sent()), said.unwrap_or_default().to_string())
        };
        let refused = (String::new(), "Not sent: Claude's prompt is not on screen".to_owned());
        let shell = "user@box:~$ printf '\\e]777;manifold;{\"k\":\"ready\"}\\a'\r\nuser@box:~$ ";
        assert_eq!(send(shell, cx), refused, "typed into a shell");
        let rule = "─".repeat(30);
        let claude = format!("● ok\r\n\r\n{rule}\r\n❯ \r\n{rule}\r\n  ? for shortcuts");
        assert_eq!(send(&claude, cx), ("fix it\r".to_owned(), "Sent to the agent".to_owned()));
        // #571: Claude ended without its SessionEnd hook (Pulse still says ready), and the shell
        // took the pane back under its last frame.
        let crashed = format!("{claude}\r\nuser@box:~$ ");
        assert_eq!(send(&crashed, cx), refused, "typed into the shell after a crash");
    }
}
