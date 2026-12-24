//! The agent office in a window of its own (Electron's `office-page.ts`, `office-window.ts`,
//! `office-host.ts`, `office-menu.ts` and `office-filter.ts` in `src/renderer/office/` at
//! 1d9af70f): every open tab a room, its panes figures acting out their Pulse status. The picture
//! is `manifold_office::scene`; this is the window around it: the header with the state pill
//! and a chip per room, zoom and pan, the name tags, and what a click and a figure's menu do in
//! the main window.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::Timelike;
use gpui::{
    App, AsyncWindowContext, Bounds, ClickEvent, Context, Corners, CursorStyle, Div, Entity,
    FocusHandle, Font, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, RenderImage, ScrollWheelEvent, ShapedLine,
    SharedString, Subscription, TextAlign, TextRun, WeakEntity, Window, WindowBounds, WindowHandle,
    WindowOptions, actions, canvas, div, fill, font, point, prelude::*, px, rgb, size,
};
use image::{Frame, RgbaImage};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::layout::{self, PaneId};
use manifold_core::tearoff::OFFICE_WINDOW_MIN;
use manifold_office::canvas::js_round;
use manifold_office::layout::{
    LabelBox, assign_stable, clamp_pan, resolve_label_overlaps, step_zoom, zoom_levels,
};
use manifold_office::picture::picture;
use manifold_office::scene::{LabelKind, Scene, SceneHit, SceneLabel};
use manifold_office::{
    Count, Figure, GroupInput, MenuAction, OFFICE_TITLE, PaneInput, Room, build_model,
    can_interrupt, counts, figure_menu, waiting, window_title,
};
use manifold_pulse::display::RowStatus;
use manifold_pulse::send::{Route, SUBMIT_GAP_MS, agent_line, agent_route};
use manifold_pulse::{PulseInfo, Status, queue, status_after_key};
use manifold_ui::{
    MenuFamily, MenuItem, OverlayHost, PromptOptions, Tip, chrome, hsla, open_menu, prompt, toast,
    toast_refused, toast_result, ui_font,
};

use super::Workspace;
use manifold_core::window_layout::Block;

actions!(workspace, [OpenOffice]);

/// Four steps a second: the cadence the scene's pixel art is drawn for.
const TICK: Duration = Duration::from_millis(250);
/// How far a press may travel and still count as a click rather than a drag.
const DRAG_SLOP: f32 = 4.0;
/// A tag pushed further than this from its figure gets a leader line back to it.
const LEADER_MIN: f32 = 8.0;
const LABEL_GAP: f32 = 2.0;
/// What shows around the building.
const FLOOR: u32 = 0x0b0b10;

const NO_AGENT: &str = "Not sent: no agent";
/// Pulse says Claude waits at its prompt, but its composer is not on the pane's screen.
const NO_PROMPT: &str = "Not sent: Claude's prompt is not on screen";
/// The agent moved on before the line could be submitted: the text waits in its input.
const NOT_SUBMITTED: &str = "Not submitted: it's in the agent's input";

/// A pane with a live agent, as a menu lists it.
pub(super) struct AgentPane {
    pub pane: PaneId,
    pub name: String,
    pub tab: String,
    /// A line would reach it now: not one on another machine, nor another agent than Claude Code.
    pub can_send: bool,
}

/// One tab as the office reads it: its room's id and name, and per pane its id, leaf id, name,
/// status and whether it was looked at since it was done.
struct Group {
    id: String,
    name: String,
    panes: Vec<(PaneId, String, String, Option<PulseInfo>, bool)>,
}

fn pane_input(p: &(PaneId, String, String, Option<PulseInfo>, bool)) -> PaneInput<'_> {
    PaneInput { leaf_id: &p.1, name: &p.2, pulse: p.3.as_ref(), seen: p.4 }
}

fn group_inputs(groups: &[Group]) -> Vec<GroupInput<'_>> {
    groups
        .iter()
        .map(|g| {
            let panes = g.panes.iter().map(pane_input).collect();
            GroupInput { id: &g.id, name: &g.name, panes }
        })
        .collect()
}

impl Workspace {
    /// The office (`openOffice`): the pane that shows it (#940), else its own window.
    pub(super) fn open_office(
        &mut self,
        _: &OpenOffice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.go_to_block_pane(Block::Office, window, cx) {
            self.open_office_window(window, cx);
        }
    }

    /// The office's own window, or the one already open brought forward.
    pub(super) fn open_office_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(office) = self.open.office
            && office.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            return;
        }
        let Some(main) = window.window_handle().downcast::<Workspace>() else { return };
        let origin = window.bounds().origin + point(px(60.0), px(60.0));
        let mut bounds = Bounds { origin, size: size(px(1200.0), px(760.0)) };
        // On the main window's display, whole (Electron clamps to `availWidth/availHeight`).
        if let Some(area) = window.display(cx).map(|d| d.visible_bounds()) {
            bounds.size = bounds.size.min(&area.size);
            let far = area.origin + point(area.size.width, area.size.height);
            bounds.origin.x = bounds.origin.x.min(far.x - bounds.size.width).max(area.origin.x);
            bounds.origin.y = bounds.origin.y.min(far.y - bounds.size.height).max(area.origin.y);
        }
        let min = size(px(OFFICE_WINDOW_MIN.width), px(OFFICE_WINDOW_MIN.height));
        let title = window_title(0);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(crate::window_chrome::titlebar(title)),
            window_min_size: Some(min),
            app_id: crate::linux_app_id(),
            ..WindowOptions::default()
        };
        let workspace = cx.entity();
        let build = |window: &mut Window, cx: &mut App| {
            cx.new(|cx| Office::new(workspace, main, false, window, cx))
        };
        match cx.open_window(options, build) {
            Ok(office) => self.open.office = Some(office),
            Err(e) => {
                log::error!("the office window did not open: {e:#}");
                toast_refused(window, cx, "Could not open a window for the office");
            }
        }
    }

    /// Every open tab as a room, in tab order (`officeHost.groups`): its panes in tree order,
    /// the torn-off ones after (`officePanesOf`, #645). A room's id is its tab's key, so its
    /// colour stays put when a pane closes, goes off in a window of its own, or the tab moves.
    fn office_groups(&self, cx: &App) -> Vec<Group> {
        let mut out = Vec::new();
        for index in 0..self.tabs.count() {
            let Some(key) = self.tabs.tab_key(index) else { continue };
            let ids = self.panes_in_tab(index).into_iter().filter(|id| self.panes.contains_key(id));
            let panes = ids
                .map(|p| {
                    let (name, pulse) = (self.pane_label(p).to_string(), self.pulse_of(p, cx));
                    (p, layout::leaf_id(p), name, pulse, self.done_seen(p))
                })
                .collect();
            let name = self.workspace_name(index, cx);
            let name = name.unwrap_or_else(|| self.tabs.title(index).to_owned());
            out.push(Group { id: format!("room-{}", key.number()), name, panes });
        }
        out
    }

    /// Whether the office may type into `pane`: never into one that runs on another machine
    /// (`collectTaskPanes` leaves SSH panes out).
    fn office_may_type(&self, pane: PaneId) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.launch.ssh.is_none())
    }

    /// How a reply to `pane` would travel now (`agentRoute`); `None` with nobody to read it.
    pub(super) fn office_route(&self, pane: PaneId, cx: &App) -> Option<Route> {
        if !self.office_may_type(pane) {
            return None;
        }
        agent_route(self.pulse_of(pane, cx).as_ref())
    }

    /// `line` into `pane`'s prompt queue, which Claude Code's Stop hook delivers.
    pub(super) fn queue_line(&self, pane: PaneId, line: &str) -> Sent {
        let Some(root) = self.launcher.queue_root() else { return Sent::NoAgent };
        match queue::enqueue(&root, &layout::leaf_id(pane), line) {
            Ok(entry) => Sent::Queued(entry),
            // The system's words may not be English: they go to the log.
            Err(e) => {
                log::warn!("a line for the agent was not queued: {e}");
                Sent::NotQueued
            }
        }
    }

    /// Every pane with a live agent, tab by tab: "Send to pane…" in the Memory panel.
    pub(super) fn agent_panes(&self, cx: &App) -> Vec<AgentPane> {
        let mut agents = Vec::new();
        for index in 0..self.tabs.count() {
            for pane in self.panes_in_tab(index) {
                if manifold_pulse::display::is_agent(self.pulse_of(pane, cx).as_ref()) {
                    agents.push(AgentPane {
                        pane,
                        name: self.pane_label(pane).to_string(),
                        tab: self.tabs.title(index).to_owned(),
                        can_send: self.office_route(pane, cx).is_some(),
                    });
                }
            }
        }
        agents
    }

    /// A figure's name and the facts its menu is built from, read when it opens; `None` for a
    /// pane that is gone.
    fn office_figure(&self, pane: PaneId, cx: &App) -> Option<(String, Figure)> {
        if !self.panes.contains_key(&pane) {
            return None;
        }
        let pulse = self.pulse_of(pane, cx);
        let agent = self.office_may_type(pane);
        let figure = Figure {
            can_reply: agent && agent_route(pulse.as_ref()).is_some(),
            working: agent && can_interrupt(pulse.as_ref()),
            detached: self.detached.panes.contains_key(&pane),
        };
        Some((self.pane_label(pane).to_string(), figure))
    }

    /// Esc into `pane`, if its agent still works right now (asked again at the click: an Esc
    /// that reaches a permission prompt declines it). False when nothing was sent.
    fn office_interrupt(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        let pulse = self.pulse_of(pane, cx);
        if !self.office_may_type(pane) || !can_interrupt(pulse.as_ref()) {
            return false;
        }
        let Some(view) = self.panes.get(&pane).map(|p| p.view.clone()) else { return false };
        view.read(cx).type_text("\x1b");
        // Written to the pty, the pane's own key handling never sees this Esc and Claude Code
        // reports no interrupt (#1355): the pane is told what that handling would make of it.
        if let Some(after) = status_after_key(b"\x1b", pulse.as_ref()) {
            view.update(cx, |view, cx| view.set_status(after, cx));
        }
        true
    }

    /// The sidebar's Close pane from the office: the pane in front, then the two-press close.
    /// Whether it is still there (armed), `None` when it was gone already.
    fn office_close(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if !self.panes.contains_key(&pane) {
            return None;
        }
        self.select_tab_of(pane, window, cx);
        self.activate(pane, window, cx);
        self.close_press(pane, window, cx);
        Some(self.panes.contains_key(&pane))
    }
}

/// Where the scene was shown last, in device pixels of the office's canvas.
#[derive(Clone, Copy, Default)]
struct View {
    ox: f32,
    oy: f32,
    scale: f32,
    /// The display's scale factor.
    sf: f32,
    /// The canvas, in device pixels.
    cw: f32,
    ch: f32,
}

/// A tag or plate where it ended up, in logical pixels of the canvas.
struct Placed {
    label: SceneLabel,
    at: LabelBox,
    /// The point it hangs over.
    anchor: (f32, f32),
    s: f32,
}

struct Drag {
    from: Point<Pixels>,
    pan: (f32, f32),
    moved: bool,
}

/// The picture on the GPU, and what it was made from.
struct Shown {
    key: (u64, u32, [i32; 4], (i32, i32), bool),
    image: Arc<RenderImage>,
}

/// The main window as the office reaches it (#940): by its handle from the office's own window;
/// from inside the main window, whose handle is busy while it dispatches, by its workspace and
/// the window at hand.
#[derive(Clone)]
struct Main {
    handle: WindowHandle<Workspace>,
    here: Option<WeakEntity<Workspace>>,
}

impl Main {
    fn update<R>(
        &self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> Option<R> {
        match &self.here {
            Some(ws) => ws.update(cx, |ws, cx| f(ws, window, cx)).ok(),
            None => self.handle.update(cx, |ws, window, cx| f(ws, window, cx)).ok(),
        }
    }
}

pub struct Office {
    workspace: WeakEntity<Workspace>,
    main: Main,
    /// Drawn in a pane of the main window (#940), not in a window of its own.
    embedded: bool,
    /// Painted since the last step: an embedded office no pane shows now steps no picture.
    painted: bool,
    scene: Scene,
    steps: u64,
    /// The window's title as last set: set again only when it changes.
    title: String,
    /// The palette slot per room, kept while the window is open: a closed tab recolours nobody.
    room_slots: HashMap<String, usize>,
    /// A pane of each room's tab, to select it by.
    room_tab: HashMap<String, PaneId>,
    rooms: Vec<Room>,
    /// The hover text per figure.
    titles: HashMap<String, String>,
    waiting: HashSet<String>,
    /// The header's pill: how many agents are in each state (#756).
    counts: Vec<Count>,
    /// Every figure that does not wait is dimmed (the pill's "needs you" pressed).
    wait_filter: bool,
    /// `None`: fit the building.
    zoom: Option<f32>,
    pan: (f32, f32),
    view: View,
    bounds: Bounds<Pixels>,
    placed: Vec<Placed>,
    hover: Option<String>,
    /// Something clickable is under the pointer: a figure, a tag or a room's plate.
    pointing: bool,
    drag: Option<Drag>,
    shown: Option<Shown>,
    overlay: Entity<OverlayHost>,
    pub(super) focus: FocusHandle,
    _release: Option<Subscription>,
}

impl Office {
    /// The office in `window`: its own (`embedded` false), or the main window where a pane shows
    /// it, whose overlay and keyboard stay the workspace's.
    pub(super) fn new(
        workspace: Entity<Workspace>,
        main: WindowHandle<Workspace>,
        embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let (overlay, release) = if embedded {
            let overlay = OverlayHost::for_window(window, cx);
            (overlay.unwrap_or_else(|| OverlayHost::install(window, cx)), None)
        } else {
            let overlay = OverlayHost::install(window, cx);
            overlay.update(cx, |h, _| h.set_root_focus(focus.clone()));
            window.focus(&focus, cx);
            // The main window takes the office with it, as Electron's child window goes.
            let release =
                cx.observe_release_in(&workspace, window, |_, _, window, _| window.remove_window());
            (overlay, Some(release))
        };
        let here = embedded.then(|| workspace.downgrade());
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update_in(cx, |office, window, cx| office.step(window, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        // The workspace that opens the office is busy doing so: the first look waits for it.
        cx.defer_in(window, |office, window, cx| office.step(window, cx));
        Office {
            workspace: workspace.downgrade(),
            main: Main { handle: main, here },
            embedded,
            painted: true,
            scene: Scene::default(),
            steps: 0,
            title: String::new(),
            room_slots: HashMap::new(),
            room_tab: HashMap::new(),
            rooms: Vec::new(),
            titles: HashMap::new(),
            waiting: HashSet::new(),
            counts: Vec::new(),
            wait_filter: false,
            zoom: None,
            pan: (0.0, 0.0),
            view: View::default(),
            bounds: Bounds::default(),
            placed: Vec::new(),
            hover: None,
            pointing: false,
            drag: None,
            shown: None,
            overlay,
            focus,
            _release: release,
        }
    }

    /// Reads the panes again and draws the next step (`refresh` and the frame loop in one: the
    /// figures move at the tick, never at the rate Pulse lines come in).
    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            if !self.embedded {
                window.remove_window();
            }
            return;
        };
        let groups = workspace.read(cx).office_groups(cx);
        let ids: Vec<&str> = groups.iter().map(|g| g.id.as_str()).collect();
        self.room_slots = assign_stable(&self.room_slots, &ids);
        self.rooms = build_model(&group_inputs(&groups), Some(&self.room_slots));
        let first = groups.iter().filter_map(|g| Some((g.id.clone(), g.panes.first()?.0)));
        self.room_tab = first.collect();
        let agents = self.rooms.iter().flat_map(|r| &r.agents);
        self.titles = agents.map(|a| (a.id.clone(), a.title.clone())).collect();
        self.waiting = waiting(&self.rooms).into_iter().map(String::from).collect();
        self.counts = counts(&self.rooms);
        // Nothing waits any more: the filter goes off by itself, it would only dim everything.
        if self.waiting.is_empty() {
            self.wait_filter = false;
        }
        let title = window_title(self.waiting.len());
        if title != self.title && !self.embedded {
            window.set_window_title(&title);
            self.title = title;
        }
        // Minimised or fully covered, nothing would be seen: the picture waits (as a page's
        // animation frames stop), the title above still counts who waits.
        if !window.is_visible() || !std::mem::replace(&mut self.painted, false) {
            return;
        }
        self.scene.step(&self.rooms, chrono::Local::now().hour());
        self.steps += 1;
        cx.notify();
    }

    /// The largest scale at which the whole building fits, with a small margin.
    fn fit_scale(&self) -> f32 {
        let img = self.scene.image();
        let (sw, sh) = (img.width().max(1) as f32, img.height().max(1) as f32);
        let View { cw, ch, sf, .. } = self.view;
        ((cw - 16.0 * sf) / sw).min((ch - 16.0 * sf) / sh).max(0.05)
    }

    /// One zoom stop up or down, keeping the scene point under `at` (device pixels of the
    /// canvas) where it is; without a point, the middle.
    fn zoom_by(&mut self, up: bool, at: Option<(f32, f32)>, cx: &mut Context<Self>) {
        let View { ox, oy, scale: current, cw, ch, .. } = self.view;
        if current <= 0.0 {
            return;
        }
        let next = step_zoom(&zoom_levels(self.fit_scale()), current, up);
        if next == current {
            return;
        }
        let p = at.unwrap_or((cw / 2.0, ch / 2.0));
        let (sx, sy) = ((p.0 - ox) / current, (p.1 - oy) / current);
        self.zoom = Some(next);
        self.pan = (p.0 - sx * next, p.1 - sy * next);
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        self.zoom = None;
        self.pan = (0.0, 0.0);
        cx.notify();
    }

    /// A window position in logical pixels of the canvas.
    fn local(&self, at: Point<Pixels>) -> (f32, f32) {
        let p = at - self.bounds.origin;
        (f32::from(p.x), f32::from(p.y))
    }

    /// What is under a canvas point: a placed tag first (it is drawn on top), then a figure.
    fn hit_at(&self, (x, y): (f32, f32)) -> Option<(LabelKind, String)> {
        for p in self.placed.iter().rev() {
            let b = p.at;
            if (b.x..=b.x + b.w).contains(&x) && (b.y..=b.y + b.h).contains(&y) {
                return Some((p.label.kind, p.label.id.clone()));
            }
        }
        let under = self.scene.hits().iter().filter(|h| {
            let (bx, by, bw, bh) = self.on_canvas(h);
            (bx..=bx + bw).contains(&x) && (by..=by + bh).contains(&y)
        });
        // Of overlapping figures the one in front, whose feet are lowest: the scene draws back
        // to front by depth, which runs down the screen (the hits come in the rooms' agent order).
        let hit = under.max_by(|a, b| (a.y + a.h).total_cmp(&(b.y + b.h)))?;
        Some((LabelKind::Agent, hit.id.clone()))
    }

    /// A figure's footprint in logical pixels of the canvas.
    fn on_canvas(&self, h: &SceneHit) -> (f32, f32, f32, f32) {
        let View { ox, oy, scale, sf, .. } = self.view;
        ((ox + h.x * scale) / sf, (oy + h.y * scale) / sf, h.w * scale / sf, h.h * scale / sf)
    }

    fn set_hover(&mut self, hit: Option<(LabelKind, String)>, cx: &mut Context<Self>) {
        let pointing = hit.is_some();
        let id = hit.filter(|(kind, _)| *kind == LabelKind::Agent).map(|(_, id)| id);
        if id != self.hover || pointing != self.pointing {
            self.hover = id;
            self.pointing = pointing;
            cx.notify();
        }
    }

    fn wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = f32::from(e.delta.pixel_delta(px(16.0)).y);
        if dy == 0.0 {
            return;
        }
        let (x, y) = self.local(e.position);
        let sf = self.view.sf;
        self.zoom_by(dy > 0.0, Some((x * sf, y * sf)), cx);
    }

    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if e.click_count == 2 {
            self.drag = None;
            self.fit(cx);
            return;
        }
        self.drag = Some(Drag { from: e.position, pan: self.pan, moved: false });
    }

    fn moved(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.drag
            && e.pressed_button == Some(MouseButton::Left)
        {
            let d = e.position - drag.from;
            let (dx, dy) = (f32::from(d.x), f32::from(d.y));
            if !drag.moved && dx.hypot(dy) < DRAG_SLOP {
                return;
            }
            drag.moved = true;
            let sf = self.view.sf;
            self.pan = (drag.pan.0 + dx * sf, drag.pan.1 + dy * sf);
            cx.notify();
            return;
        }
        // The button went up somewhere this window did not see: the drag is over.
        self.drag = None;
        let hit = self.hit_at(self.local(e.position));
        self.set_hover(hit, cx);
    }

    fn release(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let drag = self.drag.take();
        let hit = self.hit_at(self.local(e.position));
        if drag.is_none_or(|d| d.moved) {
            self.set_hover(hit, cx);
            cx.notify();
            return;
        }
        match hit {
            Some((LabelKind::Agent, leaf)) => self.select_pane(&leaf, window, cx),
            Some((LabelKind::Room, room)) => self.select_room(&room, window, cx),
            None => {}
        }
    }

    /// A figure was clicked, or Go to pane: its pane in front in the main window.
    fn select_pane(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.main.update(window, cx, |ws, window, cx| ws.show_pane_of(leaf, window, cx));
    }

    /// A room's chip or plate was clicked: its tab in front in the main window.
    fn select_room(&mut self, room: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&pane) = self.room_tab.get(room) else { return };
        self.main.update(window, cx, |ws, window, cx| {
            ws.select_tab_of(pane, window, cx);
            window.activate_window();
        });
    }

    /// A figure's menu (`openFigureMenu`), its facts read off the live pane.
    fn figure_menu_at(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((LabelKind::Agent, leaf)) = self.hit_at(self.local(e.position)) else { return };
        let Some(pane) = layout::pane_of(&leaf) else { return };
        let facts = self.main.update(window, cx, |ws, _, cx| ws.office_figure(pane, cx));
        let Some(Some((name, figure))) = facts else { return };
        let (main, office) = (self.main.clone(), cx.entity().downgrade());
        let mut items = Vec::new();
        for entry in figure_menu(figure, true) {
            if entry.separator_before {
                items.push(MenuItem::Separator);
            }
            let (leaf, name, office, main) =
                (leaf.clone(), name.clone(), office.clone(), main.clone());
            let item = MenuItem::item(entry.label, move |window, cx| match entry.action {
                MenuAction::Reply => ask_reply(office.clone(), pane, &name, window, cx),
                MenuAction::Interrupt => {
                    let sent = main.update(window, cx, |ws, _, cx| ws.office_interrupt(pane, cx));
                    if sent.unwrap_or(false) {
                        toast(window, cx, "Interrupt sent");
                    } else {
                        toast_refused(window, cx, "Not working anymore");
                    }
                }
                MenuAction::GoToPane => {
                    main.update(window, cx, |ws, window, cx| ws.show_pane_of(&leaf, window, cx));
                }
                MenuAction::TearOff => {
                    main.update(window, cx, |ws, window, cx| {
                        // Where the sidebar's entry would open it: the middle of the main window.
                        let view = window.viewport_size();
                        let at = point(view.width / 2.0, view.height / 2.0);
                        ws.tear_off(pane, at, window, cx);
                    });
                }
                MenuAction::Close => {
                    let armed =
                        main.update(window, cx, |ws, window, cx| ws.office_close(pane, window, cx));
                    // The arm shows on the pane in the main window, behind this one.
                    if matches!(armed, Some(Some(true))) {
                        toast(window, cx, "Press again to close");
                    }
                }
            });
            items.push(if entry.disabled { item.disabled() } else { item });
        }
        open_menu(window, cx, MenuFamily::Context, e.position, items);
    }

    /// The pill's "needs you": dims every figure that does not wait, or shows them all again.
    fn toggle_wait_filter(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.wait_filter = !self.wait_filter && !self.waiting.is_empty();
        cx.notify();
    }

    /// Esc closes the office; `+`, `-` and `0` zoom in, out and back to the fit. An open menu
    /// keeps its own keys.
    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        if m.alt || m.control || m.platform || self.overlay.read(cx).menu_open() {
            return;
        }
        match (e.keystroke.key.as_str(), e.keystroke.key_char.as_deref()) {
            // Embedded, there is no window of its own to close (#940).
            ("escape", _) if !m.shift && !self.embedded => window.remove_window(),
            (_, Some("+" | "=")) => self.zoom_by(true, None, cx),
            (_, Some("-")) => self.zoom_by(false, None, cx),
            (_, Some("0")) => self.fit(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The scene at the current zoom, then the tags and plates over it at screen resolution.
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        self.bounds = bounds;
        self.painted = true;
        window.paint_quad(fill(bounds, rgb(FLOOR)));
        let sf = window.scale_factor();
        let cw = (f32::from(bounds.size.width) * sf).round().max(1.0);
        let ch = (f32::from(bounds.size.height) * sf).round().max(1.0);
        self.view = View { cw, ch, sf, ..self.view };
        let img = self.scene.image();
        let (sw, sh) = (img.width() as f32, img.height() as f32);
        if sw == 0.0 || sh == 0.0 {
            return;
        }
        let levels = zoom_levels(self.fit_scale());
        let (lo, hi) = (levels[0], levels[levels.len() - 1]);
        // A zoom picked before a resize stays valid only within the stops that exist now.
        let scale = self.zoom.map_or(lo, |z| z.clamp(lo, hi));
        self.pan = clamp_pan(self.pan, (sw * scale, sh * scale), (cw, ch));
        let (ox, oy) = (js_round(self.pan.0), js_round(self.pan.1));
        self.view = View { ox, oy, scale, sf, cw, ch };
        self.paint_scene(bounds, window);
        // Tags shrink with the scene below 1x (they would cover it), never grow above it.
        self.placed = self.place_labels(scale.clamp(0.6, 1.0), window);
        let origin = bounds.origin;
        for p in &self.placed {
            let hovered = self.hover.as_ref() == Some(&p.label.id);
            match p.label.kind {
                LabelKind::Room => plate(p, origin, window, cx),
                LabelKind::Agent => tag(p, origin, hovered, window, cx),
            }
        }
    }

    /// The scene as one picture at device resolution: cut to the window and grown by the whole
    /// zoom factor pixel by pixel (crisp), or whole and shrunk by the GPU below 1x. The waiting
    /// filter darkens everything but the waiting figures.
    fn paint_scene(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        let View { ox, oy, scale, sf, cw, ch } = self.view;
        let img = self.scene.image();
        let (sw, sh) = (img.width() as f32, img.height() as f32);
        // The device-pixel rectangle the picture covers, and where in the scene it starts at
        // what zoom.
        let (rect, origin, grown) = if scale >= 1.0 {
            let (x1, y1) = ((ox + sw * scale).min(cw), (oy + sh * scale).min(ch));
            let r = [ox.max(0.0), oy.max(0.0), x1, y1];
            (r, (r[0] - ox, r[1] - oy), scale)
        } else {
            ([ox, oy, ox + sw * scale, oy + sh * scale], (0.0, 0.0), 1.0)
        };
        let (w, h) = if scale >= 1.0 { (rect[2] - rect[0], rect[3] - rect[1]) } else { (sw, sh) };
        if w < 1.0 || h < 1.0 {
            return;
        }
        let lit: Vec<&SceneHit> = match self.wait_filter {
            true => self.scene.hits().iter().filter(|h| self.waiting.contains(&h.id)).collect(),
            false => Vec::new(),
        };
        let veil = self.wait_filter.then_some(lit.as_slice());
        // The pan is part of it: above 1x the picture is cut out at it, and a drag moves it
        // while the rectangle on the canvas stays the same.
        let pan = (ox as i32, oy as i32);
        let key = (self.steps, scale.to_bits(), rect.map(|v| v as i32), pan, self.wait_filter);
        if self.shown.as_ref().is_none_or(|s| s.key != key) {
            let bytes = picture(img, (w as u32, h as u32), origin, grown, veil);
            let Some(buffer) = RgbaImage::from_raw(w as u32, h as u32, bytes) else { return };
            let image = Arc::new(RenderImage::new([Frame::new(buffer)]));
            if let Some(old) = self.shown.replace(Shown { key, image }) {
                let _ = window.drop_image(old.image);
            }
        }
        let Some(shown) = &self.shown else { return };
        let to_px = |v: f32| px(v / sf);
        let image_bounds = Bounds {
            origin: bounds.origin + point(to_px(rect[0]), to_px(rect[1])),
            size: size(to_px(rect[2] - rect[0]), to_px(rect[3] - rect[1])),
        };
        let image = shown.image.clone();
        let _ = window.paint_image(bounds, image_bounds, Corners::default(), image, 0, false);
    }

    /// Every tag and plate where the scene hung it, the overlapping ones pushed apart.
    fn place_labels(&self, s: f32, window: &Window) -> Vec<Placed> {
        let View { ox, oy, scale, sf, .. } = self.view;
        let raw: Vec<Placed> = self
            .scene
            .labels()
            .iter()
            .map(|l| {
                let mut label = l.clone();
                // Under the waiting filter a figure that does not wait has a dimmed tag.
                if self.wait_filter && l.kind == LabelKind::Agent && !self.waiting.contains(&l.id) {
                    label.dim = true;
                }
                let (x, y) = ((ox + l.x * scale) / sf, (oy + l.y * scale) / sf);
                let (w, h) = match label.kind {
                    LabelKind::Room => plate_size(&label, s, window),
                    LabelKind::Agent => tag_size(&label, s, window),
                };
                let at = LabelBox { x: js_round(x - w / 2.0), y: js_round(y - h), w, h };
                Placed { label, at, anchor: (x, y), s }
            })
            .collect();
        let boxes: Vec<LabelBox> = raw.iter().map(|p| p.at).collect();
        let moved = resolve_label_overlaps(&boxes, js_round(LABEL_GAP * s));
        raw.into_iter().zip(moved).map(|(p, at)| Placed { at, ..p }).collect()
    }

    /// The hovered figure's full text, as a tooltip beside it (Electron's canvas `title`).
    fn hover_tip(&self) -> Option<Div> {
        let id = self.hover.as_ref()?;
        let hit = self.scene.hits().iter().find(|h| h.id == *id)?;
        let title = self.titles.get(id)?.clone();
        let (x, y, w, h) = self.on_canvas(hit);
        let spot = div().w(px(w)).h(px(h));
        let tip = Tip::new(SharedString::from(format!("office-tip-{id}")), title, spot);
        Some(div().absolute().left(px(x)).top(px(y)).child(tip))
    }

    /// The header: the title, the pill counting the agents by state, and a chip per room.
    fn header(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let chip = |id: SharedString| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .max_w(px(160.0))
                .px(px(9.0))
                .py(px(2.0))
                .rounded(px(999.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .whitespace_nowrap()
                .overflow_hidden()
                // Clicked, not a part of the title bar that moves the window.
                .occlude()
        };
        let dot = |c: u32| div().flex_none().size(px(7.0)).rounded(px(4.0)).bg(rgb(c));
        let parts = self.counts.iter().map(|c| {
            // Each state's mark wherever it shows (#752).
            let shape = super::pulse::mark_shape(Some(RowStatus::Pulse(c.status)));
            let pressed = c.status == Status::Waiting && self.wait_filter;
            let ground = if pressed { t.bg_active } else { t.bg_elev };
            let part = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.0))
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(999.0))
                .child(manifold_ui::mark(shape, t.state(c.status.color()), ground, 7.0))
                .child(c.text.clone());
            if c.status != Status::Waiting {
                return part.into_any_element();
            }
            let tip = if self.wait_filter { "Show all" } else { "Show only these" };
            // Pressed as the old waiting chip was; its border in place of its padding.
            let edge = if self.wait_filter { t.border_active } else { t.border.with_alpha(0.0) };
            let body = part
                .id("office-waiting")
                .py(px(0.0))
                .border_1()
                .border_color(hsla(edge))
                .cursor_pointer()
                .when(self.wait_filter, |d| d.bg(hsla(t.bg_active)))
                .on_click(cx.listener(Self::toggle_wait_filter));
            Tip::new("office-waiting-tip", tip, body).into_any_element()
        });
        // A room chip's look with the parts in it; unlike a room chip it never shrinks.
        let pill = (!self.counts.is_empty()).then(|| {
            div()
                .id("office-pill")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.0))
                .px(px(3.0))
                .py(px(1.0))
                .rounded(px(999.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .whitespace_nowrap()
                // Clicked, not a part of the title bar that moves the window.
                .occlude()
                .children(parts)
        });
        let rooms = self.rooms.iter().map(|r| {
            let n = r.agents.len();
            let plural = if n == 1 { "" } else { "s" };
            let tip = format!("{} \u{2014} {n} pane{plural} \u{b7} click to open the tab", r.name);
            let (room, label) = (r.id.clone(), format!("{} \u{b7} {n}", r.name));
            let body = chip(format!("office-room-{}", r.id).into())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.select_room(&room, window, cx)
                }))
                .child(dot(r.color))
                .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().child(label));
            // A room's chip shrinks (to its ellipsis) when the row runs out of room
            // (`.of-chip`); the pill does not.
            Tip::new(SharedString::from(format!("office-room-tip-{}", r.id)), tip, body)
                .min_w(px(0.0))
        });
        // The window's title bar: it moves the window, and only the chips are clicked in it.
        // Embedded (#940), a plain bar of the same height.
        let height = crate::window_chrome::TITLE_BAR_HEIGHT + 1.0;
        let bar = if self.embedded {
            div().flex().flex_none().items_center().h(px(height)).px(px(14.0))
        } else {
            crate::window_chrome::drag_bar(t, height, 14.0)
        };
        bar.gap(px(12.0))
            .border_b_1()
            .border_color(hsla(t.border_soft()))
            .child(
                // In a narrow window the title is cut before the pill.
                div()
                    .flex()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .child(crate::icons::mark(crate::icons::Mark::Title, t))
                    .child(manifold_ui::cut_text("office-title", OFFICE_TITLE)),
            )
            .children(pill)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .justify_end()
                    .items_center()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .children(rooms),
            )
    }
}

impl Render for Office {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let this = cx.entity();
        let cursor = match (&self.drag, self.pointing) {
            (Some(Drag { moved: true, .. }), _) => CursorStyle::ClosedHand,
            (_, true) => CursorStyle::PointingHand,
            _ => CursorStyle::OpenHand,
        };
        let scene = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                this.update(cx, |office, cx| office.paint(bounds, window, cx));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let body = div()
            .id("office-body")
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(rgb(0x0c0c10))
            .cursor(cursor)
            .on_scroll_wheel(cx.listener(Self::wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::figure_menu_at))
            .on_mouse_move(cx.listener(Self::moved))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                // The drag is kept: one that leaves and comes back with the button held is
                // still a drag.
                if !hovered {
                    this.set_hover(None, cx);
                }
            }))
            .child(scene)
            .children(self.hover_tip());
        let content = div()
            .track_focus(&self.focus)
            .key_context("Office")
            // Embedded, the main window's root catches Esc for its menus (#940).
            .when(!self.embedded, |d| d.capture_key_down(OverlayHost::capture_escape))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.ground))
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .child(self.header(&t, cx))
            .child(body);
        if self.embedded {
            return content.debug_selector(|| "office-view".to_owned()).into_any_element();
        }
        manifold_ui::window_root(content, &self.overlay)
            .children(crate::window_chrome::window_buttons(window, &t))
            .into_any_element()
    }
}

/// Reply…: the app's text prompt, in the office's window, then the line to the agent.
fn ask_reply(
    office: WeakEntity<Office>,
    pane: PaneId,
    name: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let check = |text: &str| match agent_line(text) {
        Some(_) => Ok(()),
        None => Err(SharedString::from("Nothing to send")),
    };
    let opts = PromptOptions {
        title: format!("Reply to {name}").into(),
        initial: SharedString::default(),
        placeholder: "Message".into(),
        ok_label: "Send".into(),
        cancel_label: "Cancel".into(),
        validate: Some(Rc::new(check)),
    };
    prompt(window, cx, opts, move |text, window, cx| {
        let Some(text) = text else { return };
        let _ = office.update(cx, |office, cx| {
            let main = office.main.handle;
            cx.spawn_in(window, async move |this, cx| {
                let said = send_reply(main, pane, &text, cx).await;
                let _ = this.update_in(cx, |_, window, cx| toast_result(window, cx, said));
            })
            .detach();
        });
    });
}

/// How a line went to an agent ([`send_line`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Sent {
    /// Its queue entry's file name.
    Queued(String),
    Typed,
    NoAgent,
    /// Pulse says the agent sits at its prompt, but the screen shows no Claude composer.
    NoPrompt,
    NotQueued,
    /// The agent moved on before the Enter: the text waits in its input.
    NotSubmitted,
}

impl Sent {
    /// How it went, in the toast's words.
    pub(super) fn words(&self) -> &'static str {
        match self {
            Sent::Queued(_) => "Queued for the agent",
            Sent::Typed => "Sent to the agent",
            Sent::NoAgent => NO_AGENT,
            Sent::NoPrompt => NO_PROMPT,
            Sent::NotQueued => "Not sent",
            Sent::NotSubmitted => NOT_SUBMITTED,
        }
    }

    /// Its words, `Err` unless it reached the agent or its queue: a refusal's toast.
    pub(super) fn said(&self) -> Result<&'static str, &'static str> {
        match self {
            Sent::Queued(_) | Sent::Typed => Ok(self.words()),
            _ => Err(self.words()),
        }
    }
}

/// What the office's Reply… says, in the toast's words: `Err` for a refusal.
pub(super) async fn send_reply(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    text: &str,
    cx: &mut AsyncWindowContext,
) -> Result<&'static str, &'static str> {
    let Some(line) = agent_line(text) else { return Err("Not sent: Nothing to send") };
    send_line(main, pane, &line, false, cx).await.said()
}

/// One line ([`agent_line`]) to the agent in `pane` (`sendToAgent`): typed only while it sits at
/// its own prompt, with the Enter on its own a moment later and only if it still sits there;
/// through its prompt queue otherwise.
pub(super) async fn send_line(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    line: &str,
    echoed: bool,
    cx: &mut AsyncWindowContext,
) -> Sent {
    let route = main.update(cx, |ws, _, cx| ws.office_route(pane, cx)).ok().flatten();
    match route {
        None => Sent::NoAgent,
        Some(Route::Queue) => {
            main.update(cx, |ws, _, _| ws.queue_line(pane, line)).unwrap_or(Sent::NoAgent)
        }
        Some(Route::Type) => {
            // Only where the screen shows Claude's composer too: a Pulse line is output, which any
            // program in the pane can print (#510).
            let typed = main.update(cx, |ws, _, cx| {
                let view = ws.panes.get(&pane)?.view.read(cx);
                let shown = view.shows_claude_composer();
                if shown {
                    view.type_text(line);
                }
                Some(shown)
            });
            match typed {
                Ok(Some(true)) => {}
                Ok(Some(false)) => return Sent::NoPrompt,
                _ => return Sent::NoAgent,
            }
            press_enter(main, pane, echoed.then_some(line), cx).await
        }
    }
}

/// The Enter after text in the agent's input: on its own a moment later, and only if the agent
/// still sits at its prompt. With `echo` (a line an agent wrote, #761) only once Claude's prompt
/// row shows it: a frame a dead Claude left over its shell would take the line as a command.
pub(super) async fn press_enter(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    echo: Option<&str>,
    cx: &mut AsyncWindowContext,
) -> Sent {
    let typed = manifold_core::clock::epoch_now_ms();
    cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
    // An Enter only ever goes to an agent at its own prompt, at the moment of the Enter, and not
    // when the user typed there meanwhile: it would send their half-typed words too (#761).
    let sent = main.update(cx, |ws, _, cx| {
        let user = ws.typed_at.get(&pane).is_some_and(|at| *at >= typed);
        let still = !user && ws.office_route(pane, cx) == Some(Route::Type);
        let view = ws.panes.get(&pane).map(|p| p.view.read(cx));
        let echoed =
            |v: &crate::pane::TerminalView| echo.is_none_or(|line| v.composer_echoes(line));
        let ready = view.filter(|v| still && v.shows_claude_composer() && echoed(v));
        if let Some(view) = ready {
            view.type_text("\r");
        }
        ready.is_some()
    });
    if sent.unwrap_or(false) { Sent::Typed } else { Sent::NotSubmitted }
}

/// One line of text, shaped for painting.
fn line(text: &str, size: f32, font: Font, colour: Hsla, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font,
        color: colour,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(SharedString::from(text.to_owned()), px(size), &[run], None)
}

/// A rectangle with rounded corners, `(x, y, w, h)` from `origin`.
fn rounded(
    window: &mut Window,
    origin: Point<Pixels>,
    (x, y, w, h): (f32, f32, f32, f32),
    colour: impl Into<Hsla>,
    r: f32,
) {
    let bounds = Bounds { origin: origin + point(px(x), px(y)), size: size(px(w), px(h)) };
    let colour: Hsla = colour.into();
    window.paint_quad(fill(bounds, colour).corner_radii(px(r)));
}

/// `text` from `(x, y)`, centred in a line `h` high.
fn write(
    text: &ShapedLine,
    origin: Point<Pixels>,
    (x, y, h): (f32, f32, f32),
    window: &mut Window,
    cx: &mut App,
) {
    let _ = text.paint(origin + point(px(x), px(y)), px(h), TextAlign::Left, None, window, cx);
}

fn name_line(l: &SceneLabel, s: f32, window: &Window) -> ShapedLine {
    let (size, weight) = match l.kind {
        LabelKind::Room => (js_round(13.0 * s), FontWeight::BOLD),
        LabelKind::Agent => (js_round(11.0 * s), FontWeight::SEMIBOLD),
    };
    let colour = match (l.kind, l.dim) {
        (LabelKind::Room, _) => rgb(0xf6f6fa),
        (_, true) => rgb(0xa8a8b4),
        (_, false) => rgb(0xf4f4f8),
    };
    line(&l.name, size, Font { weight, ..font(ui_font()) }, colour.into(), window)
}

fn detail_line(text: &str, s: f32, window: &Window) -> ShapedLine {
    line(text, js_round(9.0 * s), font(manifold_ui::mono_font()), rgb(0xc2c4cf).into(), window)
}

/// A room plate's box: its colour swatch and the name, padded.
fn plate_size(l: &SceneLabel, s: f32, window: &Window) -> (f32, f32) {
    let w = f32::from(name_line(l, s, window).width());
    let (sw, pad, gap) = (js_round(10.0 * s), js_round(9.0 * s), js_round(7.0 * s));
    (js_round(pad + sw + gap + w + pad) + 2.0, js_round(24.0 * s) + 2.0)
}

/// A room's name plate, hanging over the wall corner: a frame in its colour, its swatch, its
/// name.
fn plate(p: &Placed, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let (l, s) = (&p.label, p.s);
    let (sw, pad, gap) = (js_round(10.0 * s), js_round(9.0 * s), js_round(7.0 * s));
    let (w, h) = (p.at.w - 2.0, p.at.h - 2.0);
    let (bx, by) = (p.at.x + 1.0, p.at.y + 1.0);
    let colour = rgb(l.color);
    rounded(window, origin, (bx - 1.0, by - 1.0, w + 2.0, h + 2.0), colour, js_round(6.0 * s));
    rounded(window, origin, (bx, by, w, h), rgb(0x15151c), js_round(5.0 * s));
    rounded(window, origin, (bx + pad, by + (h - sw) / 2.0, sw, sw), colour, js_round(2.0 * s));
    write(&name_line(l, s, window), origin, (bx + pad + sw + gap, by, h), window, cx);
}

/// A tag's box: the name pill, and the detail line under it when there is one.
fn tag_size(l: &SceneLabel, s: f32, window: &Window) -> (f32, f32) {
    let (dot, pad, gap) = (js_round(6.0 * s), js_round(6.0 * s), js_round(5.0 * s));
    let mut w = pad + dot + gap + f32::from(name_line(l, s, window).width()) + pad;
    let mut h = js_round(18.0 * s);
    if let Some(detail) = l.detail.as_deref().filter(|_| !l.dim) {
        w = w.max(f32::from(detail_line(detail, s, window).width()) + pad * 2.0);
        h += js_round(2.0 * s) + js_round(14.0 * s);
    }
    (js_round(w), h)
}

/// A figure's tag: a pill with its Pulse dot and name, the detail under it, and a thin leader
/// line back to the figure when the tag was pushed off it.
fn tag(p: &Placed, origin: Point<Pixels>, hovered: bool, window: &mut Window, cx: &mut App) {
    let (l, s) = (&p.label, p.s);
    let (dot, pad, gap) = (js_round(6.0 * s), js_round(6.0 * s), js_round(5.0 * s));
    let h = js_round(18.0 * s);
    let (x, by) = (p.at.x + p.at.w / 2.0, p.at.y);
    let thin = px(s.round().max(1.0));
    let bottom = p.at.y + p.at.h;
    if p.anchor.1 - bottom > LEADER_MIN * s {
        let colour = if l.dim { gpui::rgba(0xa8a8b473) } else { gpui::rgba(0xf4f4f88c) };
        let mut path = PathBuilder::stroke(thin);
        path.move_to(origin + point(px(js_round(x) + 0.5), px(bottom)));
        path.line_to(origin + point(px(js_round(p.anchor.0) + 0.5), px(p.anchor.1)));
        if let Ok(path) = path.build() {
            window.paint_path(path, colour);
        }
    }
    let name = name_line(l, s, window);
    let w = js_round(pad + dot + gap + f32::from(name.width()) + pad);
    let bx = js_round(x - w / 2.0);
    let mut pill: Hsla = rgb(if hovered { 0x2a2a36 } else { 0x121218 }).into();
    pill.a = if l.dim {
        0.55
    } else if hovered {
        1.0
    } else {
        0.92
    };
    let bounds = Bounds { origin: origin + point(px(bx), px(by)), size: size(px(w), px(h)) };
    let quad = fill(bounds, pill).corner_radii(px(js_round(4.0 * s)));
    let quad = if hovered { quad.border_widths(thin).border_color(rgb(l.color)) } else { quad };
    window.paint_quad(quad);
    rounded(window, origin, (bx + pad, by + (h - dot) / 2.0, dot, dot), rgb(l.color), dot / 2.0);
    write(&name, origin, (bx + pad + dot + gap, by, h), window, cx);
    if let Some(detail) = l.detail.as_deref().filter(|_| !l.dim) {
        let text = detail_line(detail, s, window);
        let tw = f32::from(text.width());
        let (dw, dh) = (js_round(tw + pad * 2.0), js_round(14.0 * s));
        let dy = by + h + js_round(2.0 * s);
        let mut back: Hsla = rgb(0x121218).into();
        back.a = 0.85;
        rounded(window, origin, (js_round(x - dw / 2.0), dy, dw, dh), back, js_round(3.0 * s));
        write(&text, origin, (x - tw / 2.0, dy, dh), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::pulse::tests::{set_status, setup};
    use super::{build_model, group_inputs};
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_pulse::Status;

    /// #940: a click in the office a pane of the main window shows reaches the workspace there
    /// (`Main::here`): a figure's pane comes to the front, its tab with it.
    #[gpui::test]
    fn a_click_in_the_offices_pane_brings_a_figures_pane_to_the_front(cx: &mut TestAppContext) {
        use super::super::areas::tests::{draw, window};
        let (view, cx) = window(cx);
        let block = super::Block::Office;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(block, window, cx)));
        draw(cx);
        let office = cx.update(|_, cx| view.read(cx).office_view.clone()).expect("the office");
        // The other tab in front, drawn (an agent pane's view is made as its leaf is drawn).
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(2, window, cx)));
        draw(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.active_index()), 1);
        // As a click's listener runs: the office updated, the workspace not borrowed.
        cx.update(|window, cx| office.update(cx, |o, cx| o.select_pane("pane-1", window, cx)));
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((ws.tabs.active_index(), ws.active), (0, 1), "the pane is not in front");
        });
    }

    /// #756: a finished agent's ✓ in the office stays until its pane is looked at, and its next
    /// turn's end brings it back.
    #[gpui::test]
    fn a_done_agents_check_goes_once_its_pane_is_seen(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let unseen = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let groups = view.read(cx).office_groups(cx);
                build_model(&group_inputs(&groups), None)[0].agents[0].unseen
            })
        };
        set_status(&view, 1, Status::Working, cx);
        assert!(!unseen(cx), "working");
        set_status(&view, 1, Status::Done, cx);
        assert!(unseen(cx), "done, not looked at yet");
        // A key into it: seen.
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(!unseen(cx), "typed into");
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 1, Status::Done, cx);
        assert!(unseen(cx), "its next turn ended");
    }
}
