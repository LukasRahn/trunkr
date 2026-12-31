//! The wall itself: every pane as a tile, by project, those that need the user larger and in front.
//! Its field has the keyboard: what is typed there leaves the tiles it is found on, the arrows go
//! from tile to tile, Enter leads into the pane and Esc back to where the user was. The tiles run on
//! in small while the wall is up, each looked at twice a second, a few at a time.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyView, Bounds, ClickEvent, Context, CursorStyle, Div, Entity, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    ScrollHandle, SharedString, StyleRefinement, Subscription, Task, WeakEntity, Window, div,
    point, prelude::*, px, size,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flight::{AMONG_MS, Turn};
use trunkr_core::layout::{PaneId, Rect, Toward};
use trunkr_core::overview::{self, Found, Group, Head, Words};
use trunkr_core::sftp::visible_name;
use trunkr_pulse::state::AgentState;
use trunkr_ui::text_input_actions::{Down, Left, Right, Up};
use trunkr_ui::{
    MenuFamily, ScrollArea, TextFieldEvent, TextInput, chrome, cut_text, hsla, mono_ms, motion,
    ui_font,
};

use super::Origin;
use super::tile::{Shown, Tile};
use crate::chat_pane::stage::{Beat, GLIDE, Spring};
use crate::flight::{self, Places, Way};
use crate::icons::{self, icon};
use crate::window_chrome::TITLE_BAR_HEIGHT;
use crate::workspace::pulse::state_mark;
use crate::workspace::{CARD_RADIUS, Workspace};

/// Each tile is looked at anew this often, and so many times a wall's worth is done in parts.
const PARTS: usize = 4;
const BEAT: Duration = Duration::from_millis(125);
/// The room beside the tiles, over them with the field in it, and under them.
const SIDE: f32 = 32.0;
const OVER: f32 = 58.0;
const UNDER: f32 = 24.0;
const FIELD: (f32, f32) = (320.0, 32.0);
/// Tiles change places by themselves only once the pointer has rested, so that none comes under a
/// press meant for another; not later than this all the same.
const RESTED: Duration = Duration::from_millis(450);
const LATEST: Duration = Duration::from_secs(2);
/// How far the ring lies round its tile, and how wide it is.
const RING: (f32, f32) = (3.0, 2.0);

/// Tiles under one heading.
#[derive(Clone, Debug, PartialEq)]
struct Section {
    what: What,
    panes: Vec<PaneId>,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// Those that need the user.
    Needs,
    /// The project at this place of the list, by its id.
    Project(usize, String),
    /// Those of no project.
    Others,
}

pub(in crate::workspace) struct Wall {
    ws: WeakEntity<Workspace>,
    /// Where the user was, until they go back.
    pub(super) from: Option<Origin>,
    focus: FocusHandle,
    field: Entity<TextInput>,
    tiles: HashMap<PaneId, Entity<Tile>>,
    sections: Vec<Section>,
    /// All of them, of which `sections` has those that were found.
    all: usize,
    /// They were found by what they show, not by a name or a place.
    by_screen: bool,
    pub(super) chosen: Option<PaneId>,
    laid: overview::Wall,
    laid_for: (Vec<Group>, (f32, f32)),
    /// Where the tiles are in the window, as drawn last.
    spots: Rc<RefCell<Places>>,
    scroll: ScrollHandle,
    /// The chosen one is to be in view once it is drawn.
    seek: bool,
    ring: Option<[Spring; 4]>,
    ring_beat: Beat,
    /// When the pointer moved last, and since when the tiles wait to change places.
    moved: Option<Instant>,
    waits: Option<Instant>,
    beat: usize,
    _events: Subscription,
    _again: Task<()>,
}

/// What a flight takes with it of a pane.
pub(super) fn key_of(pane: PaneId) -> u64 {
    pane
}

impl Focusable for Wall {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Wall {
    pub(super) fn new(
        ws: &Workspace,
        from: Origin,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Wall> {
        let (weak, active) = (cx.weak_entity(), ws.active);
        let sections = sections(ws, cx);
        let panes: Vec<PaneId> = sections.iter().flat_map(|s| s.panes.clone()).collect();
        let tiles: Vec<(PaneId, Shown)> = sections
            .iter()
            .flat_map(|s| s.panes.iter().map(move |pane| (*pane, s.what == What::Needs)))
            .filter_map(|(pane, apart)| Some((pane, Shown::of(ws, pane, apart, None, cx)?)))
            .collect();
        cx.new(|cx| {
            let field = cx.new(|cx| {
                let mut field = TextInput::new(false, "", cx);
                field.set_placeholder("Find a pane".into(), cx);
                field
            });
            let events = cx.subscribe_in(
                &field,
                window,
                |this: &mut Wall, _, event, window, cx| match event {
                    TextFieldEvent::Changed => this.typed(window, cx),
                    TextFieldEvent::Submit => this.enter(window, cx),
                },
            );
            let tile = |shown| Tile { shown, size: (0.0, 0.0), chosen: false };
            let tiles =
                tiles.into_iter().map(|(pane, shown)| (pane, cx.new(|_| tile(shown)))).collect();
            let again = cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(BEAT).await;
                    if this.update_in(cx, |wall, window, cx| wall.look_again(window, cx)).is_err() {
                        return;
                    }
                }
            });
            let mut wall = Wall {
                ws: weak,
                from: Some(from),
                focus: cx.focus_handle(),
                field,
                tiles,
                all: panes.len(),
                by_screen: false,
                chosen: Some(active).filter(|pane| panes.contains(pane)).or(panes.first().copied()),
                sections,
                laid: overview::Wall::default(),
                laid_for: Default::default(),
                spots: Rc::default(),
                scroll: ScrollHandle::new(),
                seek: true,
                ring: None,
                ring_beat: Beat::default(),
                moved: None,
                waits: None,
                beat: 0,
                _events: events,
                _again: again,
            };
            wall.lay_out(window);
            wall.begin_in_front(window);
            wall.mark_chosen(cx);
            wall
        })
    }

    /// Where not all of it is in view it begins with those that need the user: the ring is at the
    /// first of them then, unless the pane the user comes from is in view beside them.
    fn begin_in_front(&mut self, window: &Window) {
        let panes = self.panes();
        let waits = self.sections.first().is_some_and(|section| section.what == What::Needs);
        let own = self.chosen.and_then(|pane| panes.iter().position(|p| *p == pane));
        let own = own.and_then(|at| self.laid.tiles.get(at));
        let below = own.is_some_and(|at| at.y + at.h > room_of(window).1);
        if waits && below {
            self.chosen = panes.first().copied();
        }
    }

    /// Where the tiles are, as drawn last.
    pub(super) fn spots(&self) -> Rc<RefCell<Places>> {
        self.spots.clone()
    }

    fn panes(&self) -> Vec<PaneId> {
        self.sections.iter().flat_map(|section| section.panes.iter().copied()).collect()
    }

    // ---- what is on it ------------------------------------------------------------------------

    /// A beat: some of the tiles are looked at, and whether any belongs elsewhere.
    fn look_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A round can lead away from it, and back.
        if !self.ws.upgrade().is_some_and(|ws| ws.read(cx).on_overview()) {
            return;
        }
        self.beat = (self.beat + 1) % PARTS;
        let view = self.scroll.bounds();
        let spots = self.spots.borrow().clone();
        let mine = spots.iter().enumerate().filter(|(n, _)| n % PARTS == self.beat);
        let in_view = mine.filter(|(_, (_, at))| view.is_empty() || at.intersects(&view));
        let panes: Vec<PaneId> = in_view.map(|(_, (key, _))| *key).collect();
        for pane in panes {
            self.look_at(pane, cx);
        }
        // What was typed is looked for in all of them, so only once in a while.
        if self.beat == 0 || self.field.read(cx).text().trim().is_empty() {
            self.settle(window, cx);
        }
    }

    fn look_at(&self, pane: PaneId, cx: &mut Context<Self>) {
        let (Some(tile), Some(ws)) = (self.tiles.get(&pane), self.ws.upgrade()) else { return };
        let apart = self.is_apart(pane);
        let shown = Shown::of(ws.read(cx), pane, apart, Some(&tile.read(cx).shown), cx);
        if let Some(shown) = shown {
            tile.update(cx, |tile, cx| tile.show(shown, cx));
        }
    }

    fn is_apart(&self, pane: PaneId) -> bool {
        let needs = self.sections.iter().filter(|section| section.what == What::Needs);
        needs.into_iter().any(|section| section.panes.contains(&pane))
    }

    /// The tiles go where they belong now, if that is elsewhere: a pane needs the user, or has its
    /// answer, one opened or closed. Not under a pointer that is on its way.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Not while all of it is on its way.
        let Some(ws) = self.ws.upgrade().filter(|_| !window.is_retouched()) else { return };
        let now = sections(ws.read(cx), cx);
        let (now, all, by_screen) = self.found_in(now, cx);
        if now == self.sections {
            self.waits = None;
            return;
        }
        let since = *self.waits.get_or_insert_with(Instant::now);
        let moves = self.moved.is_some_and(|at| at.elapsed() < RESTED);
        if moves && since.elapsed() < LATEST {
            return;
        }
        self.put(now, all, by_screen, window, cx);
    }

    /// Of `sections` what the field asks for.
    fn found_in(
        &self,
        sections: Vec<Section>,
        cx: &mut Context<Self>,
    ) -> (Vec<Section>, usize, bool) {
        let panes: Vec<PaneId> = sections.iter().flat_map(|s| s.panes.iter().copied()).collect();
        let typed = self.field.read(cx).text();
        let Some(ws) = self.ws.upgrade().filter(|_| !typed.trim().is_empty()) else {
            return (sections, panes.len(), false);
        };
        let ws = ws.read(cx);
        let words: Vec<Words> = panes.iter().map(|&pane| ws.overview_words(pane, cx)).collect();
        let shows = |index: usize| ws.overview_shows(panes[index], cx);
        let Some(found) = overview::find(&words, &typed, shows) else {
            return (sections, panes.len(), false);
        };
        let of = |pane: &PaneId| panes.iter().position(|p| p == pane).and_then(|at| found[at]);
        let by_screen = found.iter().flatten().any(|found| *found == Found::Shown);
        let kept = sections.into_iter().map(|mut section| {
            section.panes.retain(|pane| of(pane).is_some());
            section
        });
        (kept.filter(|section| !section.panes.is_empty()).collect(), panes.len(), by_screen)
    }

    /// The best of what the field finds.
    fn best(&self, cx: &mut Context<Self>) -> Option<PaneId> {
        let (typed, panes) = (self.field.read(cx).text(), self.panes());
        let ws = self.ws.upgrade()?;
        let ws = ws.read(cx);
        let words: Vec<Words> = panes.iter().map(|&pane| ws.overview_words(pane, cx)).collect();
        let found = overview::find(&words, &typed, |_| String::new())?;
        let best = panes.iter().zip(found).filter_map(|(pane, found)| Some((found?, *pane)));
        best.min_by_key(|(found, _)| *found).map(|(_, pane)| pane).or(panes.first().copied())
    }

    /// Something was typed: what it finds stays.
    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.ws.upgrade() else { return };
        let now = sections(ws.read(cx), cx);
        let (now, all, by_screen) = self.found_in(now, cx);
        if now != self.sections {
            self.put(now, all, by_screen, window, cx);
        }
        if !self.field.read(cx).text().trim().is_empty() {
            self.chosen = self.best(cx);
        } else if self.chosen.is_none() {
            self.chosen = self.panes().first().copied();
        }
        self.seek = true;
        self.mark_chosen(cx);
        cx.notify();
    }

    /// The wall has `sections` from now on: each tile goes to its new place.
    fn put(
        &mut self,
        sections: Vec<Section>,
        all: usize,
        by_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.ws.upgrade() else { return };
        let follows = self.chosen.map(key_of);
        self.fly_among(follows, window, cx);
        let was = std::mem::replace(&mut self.sections, sections);
        (self.all, self.by_screen, self.waits) = (all, by_screen, None);
        let panes = self.panes();
        for &pane in &panes {
            let apart = self.is_apart(pane);
            let before = self.tiles.get(&pane).map(|tile| tile.read(cx).shown.clone());
            let shown = Shown::of(ws.read(cx), pane, apart, before.as_ref(), cx);
            match (shown, self.tiles.get(&pane)) {
                (Some(shown), Some(tile)) => tile.update(cx, |tile, cx| tile.show(shown, cx)),
                (Some(shown), None) => {
                    let tile = Tile { shown, size: (0.0, 0.0), chosen: false };
                    self.tiles.insert(pane, cx.new(|_| tile));
                }
                (None, _) => {}
            }
        }
        let there = ws.read(cx);
        self.tiles.retain(|pane, _| there.leaf(*pane).is_some());
        // The chosen one went: the one that has its place now.
        if self.chosen.is_none_or(|pane| !panes.contains(&pane)) {
            let old: Vec<PaneId> = was.iter().flat_map(|s| s.panes.iter().copied()).collect();
            let at = self.chosen.and_then(|pane| old.iter().position(|p| *p == pane));
            let next = at.unwrap_or_default().min(panes.len().saturating_sub(1));
            self.chosen = panes.get(next).copied();
        }
        self.mark_chosen(cx);
        // Nobody to show any more: the window shows what it has instead.
        if all == 0 {
            self.back(window, cx);
        }
        cx.notify();
    }

    fn fly_among(&mut self, follows: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.spots.borrow().clone();
        if was.is_empty() || !super::flies(cx) {
            return;
        }
        let goes = self.spots.clone();
        let way = Way {
            turn: Turn::Among,
            was,
            goes: Box::new(move || goes.borrow().clone()),
            follows,
            back: false,
            holes: Vec::new(),
            over: Vec::new(),
            over_next: Vec::new(),
            ground: hsla(chrome(cx).ground),
            top: TITLE_BAR_HEIGHT,
            ms: motion::ms(cx, AMONG_MS),
        };
        flight::begin(way, window, cx);
    }

    // ---- the keyboard and the pointer ---------------------------------------------------------

    fn mark_chosen(&mut self, cx: &mut Context<Self>) {
        for (pane, tile) in &self.tiles {
            let chosen = self.chosen == Some(*pane);
            tile.update(cx, |tile, cx| {
                if tile.chosen != chosen {
                    tile.chosen = chosen;
                    cx.notify();
                }
            });
        }
    }

    fn choose(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.chosen = Some(pane);
        self.seek = true;
        self.mark_chosen(cx);
        cx.notify();
    }

    pub(super) fn arrow(&mut self, toward: Toward, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let panes = self.panes();
        let at = self.chosen.and_then(|pane| panes.iter().position(|p| *p == pane));
        let next = match at {
            Some(at) => overview::beside(&self.laid.tiles, at, toward),
            None => Some(0),
        };
        if let Some(&pane) = next.and_then(|next| panes.get(next)) {
            self.choose(pane, cx);
        }
    }

    /// The next one in their order, or the one before, round and round.
    pub(super) fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let panes = self.panes();
        if panes.is_empty() {
            return;
        }
        let at = self.chosen.and_then(|pane| panes.iter().position(|p| *p == pane));
        let next = match (at, back) {
            (None, _) => 0,
            (Some(at), false) => (at + 1) % panes.len(),
            (Some(at), true) => (at + panes.len() - 1) % panes.len(),
        };
        self.choose(panes[next], cx);
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &e.keystroke;
        let modifiers = key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        match key.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                if self.field.read(cx).text().is_empty() {
                    self.back(window, cx);
                } else {
                    self.field.update(cx, |field, cx| field.set_text("", cx));
                    self.typed(window, cx);
                }
            }
            "tab" => {
                cx.stop_propagation();
                self.step(modifiers.shift, cx);
            }
            _ => {}
        }
    }

    /// Back to where the user was.
    pub(super) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.ws.clone();
        window.defer(cx, move |window, cx| {
            let _ = ws.update(cx, |ws, cx| ws.leave_overview(window, cx));
        });
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.chosen.filter(|pane| self.panes().contains(pane)) {
            self.go_into(pane, window, cx);
        }
    }

    fn go_into(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(pane, cx);
        let ws = self.ws.clone();
        window.defer(cx, move |window, cx| {
            let _ = ws.update(cx, |ws, cx| ws.go_into(pane, window, cx));
        });
    }

    // ---- how it looks -------------------------------------------------------------------------

    /// Where the tiles stand in the room of this window.
    fn lay_out(&mut self, window: &Window) {
        let groups: Vec<Group> = self.sections.iter().map(Section::group).collect();
        let room = room_of(window);
        if self.laid_for.1 != room {
            // Another size of the window: all of it is there at once.
            self.ring = None;
        }
        if self.laid_for != (groups.clone(), room) {
            self.laid = overview::lay_out(&groups, room);
            self.laid_for = (groups, room);
        }
    }

    /// The ring in this frame, in the wall's own measure.
    fn ring_at(&mut self, at: Rect, window: &mut Window, cx: &mut Context<Self>) -> [f32; 4] {
        let goal = [at.x, at.y, at.w, at.h];
        let moves = super::flies(cx) && motion::moving(cx);
        let new = || goal.map(|at| Spring::new(at, GLIDE));
        let ring = self.ring.get_or_insert_with(new);
        let rested = ring.iter().all(Spring::rests);
        ring.iter_mut().zip(goal).for_each(|(spring, goal)| spring.to = goal);
        if !moves || window.is_retouched() {
            // What flies takes it along.
            ring.iter_mut().zip(goal).for_each(|(spring, goal)| spring.set(goal));
        }
        let secs = self.ring_beat.passed(!rested);
        ring.iter_mut().for_each(|spring| spring.run(secs));
        if !ring.iter().all(Spring::rests) {
            let wall = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(wall));
        }
        ring.map(|spring| spring.now)
    }

    fn render_field(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let typed = !self.field.read(cx).text().trim().is_empty();
        let found = self.panes().len();
        // Of none the middle of the wall says so.
        let says = (typed && found > 0).then(|| {
            let how = if self.by_screen { ", on their screen" } else { "" };
            format!("{found} of {}{how}", self.all)
        });
        let says = says.map(|says| {
            let says = div().flex_none().text_size(px(tokens::UI_FONT_XS)).child(says);
            says.text_color(hsla(t.text_faint)).debug_selector(|| "overview-count".into())
        });
        let field = div()
            .id("overview-field")
            .debug_selector(|| "overview-field".into())
            .occlude()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .w(px(FIELD.0))
            .h(px(FIELD.1))
            .px(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(if typed { t.field_focus() } else { t.field_line() }))
            .cursor(CursorStyle::IBeam)
            .text_size(px(tokens::UI_FONT_SM))
            .child(icon(icons::SEARCH, 14.0).text_color(hsla(t.text_faint)))
            .child(div().flex_1().min_w(px(0.0)).child(self.field.clone()))
            .children(says);
        div()
            .absolute()
            .top(px(((OVER - FIELD.1) / 2.0 - 3.0).round()))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(field)
    }

    fn render_head(&self, head: &Head, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let section = self.sections.get(head.group)?;
        let ws = self.ws.upgrade()?;
        let ws = ws.read(cx);
        let (mark, name): (AnyElement, SharedString) = match &section.what {
            What::Needs => {
                let mark = state_mark(AgentState::NeedsYou, t.ground, 10.0, t);
                (mark, AgentState::NeedsYou.word().into())
            }
            What::Project(at, id) => {
                let project = ws.projects.built.get(*at).filter(|project| project.id == *id)?;
                let name = visible_name(&project.name);
                (ws.picture_of(project).draw(&name).into_any_element(), name.into())
            }
            What::Others => {
                let mark = icon(icons::SHELL, 14.0).text_color(hsla(t.text_faint));
                (mark.into_any_element(), "Other tabs".into())
            }
        };
        let row = div()
            .absolute()
            .left(px(head.at.x))
            .top(px(head.at.y))
            .w(px(head.at.w))
            .h(px(head.at.h - 6.0))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(2.0))
            .text_size(px(tokens::UI_FONT_SM))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .child(mark)
            .child(div().min_w(px(0.0)).child(cut_text(("overview-head", head.group), name)));
        Some(row.when(head.again, |row| row.opacity(0.5)))
    }
}

/// The room the tiles have in this window, with none of them cut off.
fn room_of(window: &Window) -> (f32, f32) {
    let view = window.viewport_size();
    let wide = f32::from(view.width) - 2.0 * SIDE;
    let high = f32::from(view.height) - TITLE_BAR_HEIGHT - OVER - UNDER;
    (wide.max(0.0), high.max(0.0))
}

impl Section {
    fn group(&self) -> Group {
        Group { tiles: self.panes.len(), large: self.what == What::Needs }
    }
}

/// Every pane by where it belongs: those that need the user first, the longest wait before the
/// others, then the projects as the sidebar has them, then what is in none.
fn sections(ws: &Workspace, cx: &gpui::App) -> Vec<Section> {
    let needs = ws.needing(mono_ms(), cx);
    let mut projects: Vec<Section> = Vec::new();
    let mut others = Vec::new();
    for index in 0..ws.tabs.count() {
        let panes = ws.panes_in_tab(index).into_iter().filter(|pane| !needs.contains(pane));
        let Some((at, _)) = ws.spot_of_tab(index) else {
            others.extend(panes);
            continue;
        };
        let Some(project) = ws.projects.built.get(at) else { continue };
        let what = What::Project(at, project.id.clone());
        match projects.iter_mut().find(|section| section.what == what) {
            Some(section) => section.panes.extend(panes),
            None => projects.push(Section { what, panes: panes.collect() }),
        }
    }
    projects.sort_by_key(|section| match section.what {
        What::Project(at, _) => at,
        _ => usize::MAX,
    });
    let first = Section { what: What::Needs, panes: needs };
    let last = Section { what: What::Others, panes: others };
    let all = [first].into_iter().chain(projects).chain([last]);
    all.filter(|section| !section.panes.is_empty()).collect()
}

fn pixels(at: Rect) -> Bounds<Pixels> {
    Bounds::new(point(px(at.x), px(at.y)), size(px(at.w), px(at.h)))
}

impl Render for Wall {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        self.lay_out(window);
        let panes = self.panes();
        let view = window.viewport_size();
        let room = Bounds::new(
            point(px(0.0), px(TITLE_BAR_HEIGHT + OVER)),
            size(view.width, view.height - px(TITLE_BAR_HEIGHT + OVER)),
        );
        let chosen = self.chosen.and_then(|pane| panes.iter().position(|p| *p == pane));
        let chosen = chosen.and_then(|at| self.laid.tiles.get(at).copied());
        // Room for all of it, or it scrolls, to where the chosen one is first.
        let high = self.laid.high.max(0.0) + UNDER;
        let scrolls = high > f32::from(room.size.height) + 0.5;
        if std::mem::take(&mut self.seek)
            && let Some(at) = chosen
        {
            let most = px((high - f32::from(room.size.height)).max(0.0));
            let mut offset = self.scroll.offset();
            let (top, foot) = (px(at.y - overview::HEAD), px(at.y + at.h + UNDER));
            if foot + offset.y > room.size.height {
                offset.y = room.size.height - foot;
            }
            if top + offset.y < px(0.0) {
                offset.y = -top;
            }
            offset.y = offset.y.clamp(-most, px(0.0));
            self.scroll.set_offset(offset);
        }
        let offset = if scrolls { self.scroll.offset().y } else { px(0.0) };
        let origin = point(px(SIDE), room.origin.y + offset);
        let mut spots = Places::new();
        let mut tiles: Vec<AnyElement> = Vec::new();
        for (&pane, &at) in panes.iter().zip(&self.laid.tiles) {
            let Some(tile) = self.tiles.get(&pane) else { continue };
            let bounds = pixels(at);
            let there = Bounds::new(bounds.origin + origin, bounds.size);
            spots.push((key_of(pane), there));
            // Far out of view it is not drawn at all.
            if there.bottom() < room.top() - px(200.0) || there.top() > view.height + px(200.0) {
                continue;
            }
            tile.update(cx, |tile, _| tile.size = (at.w, at.h));
            let card = AnyView::from(tile.clone()).cached(StyleRefinement::default().size_full());
            tiles.push(
                div()
                    .id(("overview-tile", pane))
                    .debug_selector(move || format!("overview-tile-{pane}"))
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    .w(px(at.w))
                    .h(px(at.h))
                    // The wheel goes on to the wall.
                    .block_mouse_except_scroll()
                    .cursor_pointer()
                    .rounded(trunkr_ui::rpx(CARD_RADIUS))
                    .shadow_sm()
                    // The pane's own menu, as on its row in the sidebar.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.choose(pane, cx);
                            let at = e.position;
                            let items =
                                this.ws.update(cx, |ws, cx| ws.row_menu_items(pane, at, cx));
                            if let Ok(items) = items {
                                trunkr_ui::open_menu(window, cx, MenuFamily::Context, at, items);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.go_into(pane, window, cx);
                    }))
                    .child(card)
                    .into_any_element(),
            );
        }
        self.spots.replace(spots);
        let ring = chosen.filter(|_| !panes.is_empty()).map(|at| {
            let [x, y, w, h] = self.ring_at(at, window, cx);
            let (off, wide) = RING;
            div()
                .debug_selector(|| "overview-ring".into())
                .absolute()
                .left(px(x - off))
                .top(px(y - off))
                .w(px(w + 2.0 * off))
                .h(px(h + 2.0 * off))
                .rounded(trunkr_ui::rpx(CARD_RADIUS + off))
                .border(px(wide))
                .border_color(hsla(t.ring()))
        });
        let heads: Vec<Div> = self
            .laid
            .heads
            .clone()
            .iter()
            .filter_map(|head| self.render_head(head, &t, cx))
            .collect();
        let none = panes.is_empty().then(|| {
            div()
                .absolute()
                .top(px(120.0))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text_faint))
                .child("Nothing found")
        });
        let content = div()
            .relative()
            .ml(px(SIDE))
            .h(px(if scrolls { high } else { f32::from(room.size.height) }))
            .children(heads)
            .children(tiles)
            .children(ring);
        div()
            .id("overview")
            .debug_selector(|| "overview".into())
            .key_context("Overview")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(crate::ground::of_page(&t, cx))
            .font_family(ui_font())
            .text_color(hsla(t.text))
            // A press leaves the keyboard in the field.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, _| {
                this.moved = Some(Instant::now());
            }))
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.arrow(Toward::Up, cx)))
            .capture_action(cx.listener(|this, _: &Down, _, cx| this.arrow(Toward::Down, cx)))
            .capture_action(cx.listener(|this, _: &Left, _, cx| this.arrow(Toward::Left, cx)))
            .capture_action(cx.listener(|this, _: &Right, _, cx| this.arrow(Toward::Right, cx)))
            .capture_key_down(cx.listener(Self::key_down))
            // Beside the tiles there is nothing: a click there goes back.
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.back(window, cx)))
            .child(div().absolute().top(px(OVER)).left_0().right_0().bottom_0().child(
                ScrollArea::new("overview-scroll", &self.scroll).bar_in_margin().child(content),
            ))
            .child(self.render_field(&t, cx))
            .children(none)
    }
}
