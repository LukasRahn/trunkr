//! A project coming into the list. Made of a tab of no project, the tab's row charges up, lifts out
//! of "Other tabs" and grows into the project's box: the name that was typed rises to its head, the
//! picture pops in beside it, and what is above and below gives way, each on a spring of its own.
//! One that an agent or a dialog added grows where it goes. The box is the real one all along, so a
//! click in it counts, and what is drawn last is the list as it stands. The [`light`] of it is painted
//! over the window. It takes about a second, and is not there at all while nothing may move.

use std::collections::HashMap;

use trunkr_core::project_picture;
use trunkr_core::projects::Project;
use trunkr_core::sftp::visible_name;
use trunkr_ui::motion;

use super::*;
use crate::chat_pane::stage::{Beat, GLIDE, LIFT, MORPH, Pull, Spring, lerp, smooth};

mod light;

use light::{Ripple, Strokes};

/// When it does what, in ms: the wave through the row begins at 0, and goes on through its
/// neighbours; the row leaves, with the name; the picture comes; the box stands.
const ROLLS: f32 = 90.0;
const LEAVES: f32 = 110.0;
const POPS: f32 = 300.0;
const LANDS: f32 = 520.0;
/// When the last of its light is gone.
const OVER: f32 = 1100.0;
/// How fast the wave goes through the neighbours, in px a ms, and after how many px it is a third.
const ROLL: f32 = 1.1;
const FADES: f32 = 210.0;
/// How it pushes a neighbour, in px a second, and how that comes back.
const PUSH: f32 = 230.0;
const GIVES: Pull = (430.0, 20.0);
/// The box as it opens, and the picture in it: both go a little too far first.
const OPENS: Pull = (300.0, 24.0);
const POP: Pull = (520.0, 21.0);
/// How far the row rises.
const RISE: f32 = 4.0;
/// Around the rows of a box.
const EDGE: f32 = BOX_PAD + 1.0;

/// A place in the list, from the list's top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct At {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl At {
    fn of(drawn: Bounds<Pixels>, list: Bounds<Pixels>) -> At {
        let from = drawn.origin - list.origin;
        let size = drawn.size;
        At { x: from.x.into(), y: from.y.into(), w: size.width.into(), h: size.height.into() }
    }

    fn end(self) -> f32 {
        self.y + self.h
    }

    fn middle(self) -> f32 {
        self.y + self.h / 2.0
    }

    fn towards(self, to: At, p: f32) -> At {
        At {
            x: lerp(self.x, to.x, p),
            y: lerp(self.y, to.y, p),
            w: lerp(self.w, to.w, p),
            h: lerp(self.h, to.h, p),
        }
    }

    fn place(self, d: Div) -> Div {
        d.absolute().left(px(self.x)).top(px(self.y)).w(px(self.w)).h(px(self.h.max(0.0)))
    }
}

/// Where the sidebar drew what an arrival begins from, and the one on its way.
#[derive(Default)]
pub(super) struct Arrivals {
    pub(super) list: Rc<Cell<Bounds<Pixels>>>,
    /// The box of "Other tabs".
    pub(super) others: Rc<Cell<Bounds<Pixels>>>,
    /// What stands there while there is no project.
    pub(super) none: Rc<Cell<Bounds<Pixels>>>,
    now: RefCell<Option<Arrival>>,
    /// What stands around the one on its way, by its name in the list.
    near: RefCell<HashMap<SharedString, Near>>,
    ripple: RefCell<Option<Ripple>>,
    /// How many frames of the window came since the list was drawn.
    unlisted: Cell<u8>,
}

/// A box that the wave runs through.
struct Near {
    at: Rc<Cell<Bounds<Pixels>>>,
    gives: Spring,
    /// How much it glows still.
    heat: f32,
    hit: bool,
}

impl Default for Near {
    fn default() -> Near {
        Near { at: Rc::default(), gives: Spring::new(0.0, GIVES), heat: 0.0, hit: false }
    }
}

impl Near {
    fn step(&mut self, (from, reach): (f32, f32), secs: f32) {
        let at = self.at.get();
        let (top, end) = (f32::from(at.top()), f32::from(at.bottom()));
        let far = (top - from).max(from - end).max(0.0);
        if !self.hit && end > top && reach >= far {
            let left = (-far / FADES).exp();
            (self.hit, self.heat) = (true, left);
            self.gives.speed += if end < from { -PUSH } else { PUSH } * left;
        }
        self.gives.run(secs);
        self.heat *= (-secs / 0.26).exp();
    }

    fn rests(&self) -> bool {
        self.gives.rests() && self.heat < 0.01
    }
}

/// A tab of no project as it was drawn, before its project came.
pub(in crate::workspace) struct Leaving {
    row: At,
    /// The box it is in, and the tabs there with how tall their rows are.
    others: At,
    tabs: Vec<(TabKey, f32)>,
    first: PaneId,
}

struct Arrival {
    project: String,
    name: SharedString,
    from: Option<Leaving>,
    /// "Other tabs" has nothing left: the whole box goes.
    whole: bool,
    /// The first project there is: what stood there without one goes.
    first: bool,
    /// It was being cloned until now: its box takes the place of the one that said so.
    was_cloned: bool,
    /// Where in the list the box goes, and how tall what stood there was, less than nothing where
    /// nothing did: the gap between two boxes comes with it.
    top: f32,
    before: f32,
    /// The room kept for the box, and the rows in it.
    room_at: Rc<Cell<Bounds<Pixels>>>,
    rows_at: Rc<Cell<Bounds<Pixels>>>,
    /// From the row to the box, how far that is open, the others out of the way, off the ground, and
    /// how large the picture is.
    flies: Spring,
    opens: Spring,
    room: Spring,
    lift: Spring,
    pop: Spring,
    strokes: Strokes,
    beat: Beat,
    /// In ms.
    time: f32,
}

impl Arrival {
    /// `secs` later; whether it goes on.
    fn step(&mut self, secs: f32) -> bool {
        self.time += secs * 1000.0;
        if self.from.is_none() || self.time >= LEAVES {
            (self.flies.to, self.opens.to, self.room.to) = (1.0, 1.0, 1.0);
        }
        if self.was_cloned || self.time >= POPS {
            self.pop.to = 1.0;
        }
        if self.flies.now > 0.75 {
            self.lift.to = 0.0;
        }
        let springs =
            [&mut self.flies, &mut self.opens, &mut self.room, &mut self.lift, &mut self.pop];
        let mut moves = false;
        for spring in springs {
            spring.run(secs);
            moves |= !spring.rests();
        }
        self.strokes.step(self.time, secs);
        moves || self.time < OVER
    }

    /// How far the wave through the neighbours is.
    fn reach(&self) -> f32 {
        (self.time - ROLLS) * ROLL
    }

    /// Where it begins, down the list.
    fn begins(&self, list: Bounds<Pixels>) -> f32 {
        let room = || At::of(self.room_at.get(), list).y + HEAD_H / 2.0;
        self.from.as_ref().map_or_else(room, |from| from.row.middle())
    }

    /// Where the box goes, with `panes` rows under its head.
    fn goal(&self, panes: usize, list: Bounds<Pixels>) -> Option<At> {
        let (room, rows) = (self.room_at.get(), f32::from(self.rows_at.get().size.height));
        let guess = 2.0 * EDGE + HEAD_H + PANE_H * panes as f32;
        let h = if rows > 0.0 { rows } else { guess };
        if room.size.width > px(0.0) {
            return Some(At { h, ..At::of(room, list) });
        }
        // Before its first frame.
        let others = self.from.as_ref()?.others;
        Some(At { y: self.top, h, ..others })
    }

    /// Where the box is by now, on its way to `goal`, and where its rows begin; the row it came from
    /// is `own_y` down in it.
    fn now(&self, goal: At, own_y: f32) -> (At, f32) {
        match &self.from {
            Some(from) => {
                let row = from.row;
                let h = lerp(row.h, goal.h, self.opens.now);
                let top = lerp(row.y - own_y, goal.y, self.flies.now);
                (At { h, ..row.towards(goal, self.flies.now) }, top)
            }
            None => (At { h: self.room(goal.h).max(0.0), ..goal }, goal.y),
        }
    }

    /// How tall the room for a box of `tall` is by now.
    fn room(&self, tall: f32) -> f32 {
        lerp(self.before, tall, self.room.now)
    }

    /// Whether the name is still on its way up to the head.
    fn name_flies(&self) -> bool {
        self.from.is_some() && self.flies.now < 0.998
    }
}

/// A row of "Other tabs" while a project comes.
pub(super) enum Slot {
    Tab(usize),
    /// Where one was, this tall by now.
    Room(f32),
}

impl Workspace {
    /// The row the tab `tab` has in "Other tabs", for its project to come out of; `None` while that
    /// is not on screen.
    pub(in crate::workspace) fn leaves_loose(&self, tab: Option<TabKey>) -> Option<Leaving> {
        let index = self.tabs.index_of_key(tab?)?;
        let first = *self.panes_in_tab(index).first()?;
        let drawn = &self.sidebar.arrivals;
        let row =
            self.sidebar.keys.place_of(&RowIs::Tab(first)).filter(|_| self.sidebar.visible)?;
        let (list, others) = (drawn.list.get(), drawn.others.get());
        // Measured inside of its line.
        let others = others.dilate(px(1.0));
        // The box ends with the last row; a tab's rows end where the next one's begin.
        let loose = (0..self.tabs.count()).filter(|&at| self.spot_of_tab(at).is_none());
        let drawn = |index: usize| {
            let first = *self.panes_in_tab(index).first()?;
            Some((self.tabs.tab_key(index)?, self.sidebar.keys.place_of(&RowIs::Tab(first))?))
        };
        let tabs: Vec<_> = loose.filter_map(drawn).collect();
        let resting = self
            .resting_drafts()
            .first()
            .and_then(|draft| self.sidebar.keys.top_of(&RowIs::Draft(draft.folder.clone())));
        let end = resting.unwrap_or(others.bottom() - px(EDGE));
        let tops = tabs.iter().skip(1).map(|(_, at)| at.top()).chain([end]);
        let tabs = tabs.iter().zip(tops).map(|((key, at), next)| (*key, (next - at.top()).into()));
        Some(Leaving {
            row: At::of(row, list),
            others: At::of(others, list),
            tabs: tabs.collect(),
            first,
        })
    }

    /// The project of saved entry `id` is new in the list: it comes `from` the tab it was made of, or
    /// grows where it goes.
    pub(in crate::workspace) fn arrives(
        &mut self,
        id: &str,
        from: Option<Leaving>,
        cx: &mut Context<Self>,
    ) {
        let drawn = &self.sidebar.arrivals;
        let none = drawn.none.replace(Bounds::default());
        drawn.near.borrow_mut().clear();
        let project = self.project_of_entry(id).filter(|project| !project.hidden);
        let Some(project) = project.filter(|_| motion::moving(cx)) else {
            drawn.ripple.take();
            return drop(drawn.now.take());
        };
        // Its tab takes the colour up, whether or not the list is there to see.
        let seen = self.sidebar.visible;
        *drawn.ripple.borrow_mut() = Some(Ripple::new(project, seen));
        if !seen {
            return drop(drawn.now.take());
        }
        let cloned = self.cloned_row().filter(|_| from.is_none());
        let first = none.size.height > px(0.0);
        let loose = (0..self.tabs.count()).any(|index| self.spot_of_tab(index).is_none());
        let whole = !loose && self.resting_drafts().is_empty();
        let top = from.as_ref().filter(|_| !first).map_or(0.0, |from| from.others.y);
        let before = match &from {
            // "Just start" is there now, in the room of the box.
            Some(from) if whole => from.others.end() - top - HEAD_H - BETWEEN,
            Some(from) => from.others.y - top - BETWEEN,
            None if first => none.size.height.into(),
            None => cloned.map_or(-BETWEEN, |row| f32::from(row.size.height) + 2.0 * EDGE),
        };
        let mut lift = Spring::new(0.0, LIFT);
        lift.to = f32::from(u8::from(from.is_some()));
        let wide = f32::from(drawn.list.get().size.width);
        drawn.unlisted.set(0);
        *drawn.now.borrow_mut() = Some(Arrival {
            project: project.id.clone(),
            name: visible_name(&project.name).into(),
            strokes: Strokes::new(if from.is_some() { wide } else { 0.0 }),
            from,
            whole,
            first,
            was_cloned: cloned.is_some(),
            top,
            before,
            room_at: Rc::default(),
            rows_at: Rc::default(),
            flies: Spring::new(0.0, MORPH),
            opens: Spring::new(0.0, OPENS),
            room: Spring::new(0.0, GLIDE),
            lift,
            pop: Spring::new(0.0, POP),
            beat: Beat::default(),
            time: 0.0,
        });
        cx.notify();
    }

    /// The row of a clone that just ended, where it was drawn last.
    fn cloned_row(&self) -> Option<Bounds<Pixels>> {
        let going = |key: &u64| self.projects.pending.iter().any(|pending| pending.key == *key);
        self.sidebar.keys.place_where(|row| matches!(row, RowIs::Pending(key) if !going(key)))
    }

    /// The list is drawn in this frame.
    pub(super) fn lists_arrival(&self) {
        self.sidebar.arrivals.unlisted.set(0);
    }

    /// The window's overlay changed: what waited behind a dialog goes on.
    pub(in crate::workspace) fn arrival_goes_on(&self, cx: &mut Context<Self>) {
        if self.sidebar.arrivals.now.borrow().is_some() {
            cx.notify();
        }
    }

    /// Begins a frame of the window, before the list and the light are drawn: the arrival is one
    /// further, or over. Whether it waits: behind a question about the project it would be missed.
    fn step_arrival(&self, cx: &App) -> bool {
        let drawn = &self.sidebar.arrivals;
        let mut now = drawn.now.borrow_mut();
        let Some(arrival) = now.as_mut() else { return false };
        if arrival.time == 0.0 && self.overlay.read(cx).dialog_count() > 0 {
            return true;
        }
        // Where the list was hidden meanwhile there is nothing to see any more. It is drawn by itself,
        // so one frame without it says nothing yet.
        drawn.unlisted.set(drawn.unlisted.get().saturating_add(1));
        let here = drawn.unlisted.get() <= 5
            && self.projects.built.iter().any(|p| p.id == arrival.project && !p.hidden);
        // As fast as the animations are set to be.
        let pace = motion::ms(cx, 1000) as f32 / 1000.0;
        let mut goes_on = here && pace > 0.0;
        if goes_on {
            let secs = arrival.beat.passed(true) / pace;
            goes_on = arrival.step(secs);
            let list = drawn.list.get();
            let wave = (f32::from(list.top()) + arrival.begins(list), arrival.reach());
            for near in drawn.near.borrow_mut().values_mut() {
                near.step(wave, secs);
                goes_on |= !near.rests();
            }
        }
        if !goes_on {
            now.take();
            drawn.near.borrow_mut().clear();
        }
        false
    }

    /// How far a project on its way into the list is, in ms.
    #[cfg(test)]
    pub(in crate::workspace) fn arrival_time(&self) -> Option<f32> {
        self.sidebar.arrivals.now.borrow().as_ref().map(|arrival| arrival.time)
    }

    /// Whether project `id` is on its way into the list.
    pub(super) fn is_arriving(&self, id: &str, rail: &Rail) -> bool {
        let now = self.sidebar.arrivals.now.borrow();
        rail.keys && now.as_ref().is_some_and(|arrival| arrival.project == id)
    }

    /// `row`, which stands in the list by the name `key`: while a project comes, the wave of that runs
    /// through it.
    pub(super) fn gives_way(
        &self,
        key: impl Into<SharedString>,
        row: AnyElement,
        rail: &Rail,
    ) -> AnyElement {
        let drawn = &self.sidebar.arrivals;
        let now = drawn.now.borrow();
        let Some(arrival) = now.as_ref().filter(|_| rail.keys) else { return row };
        let mut near = drawn.near.borrow_mut();
        let near = near.entry(key.into()).or_default();
        let list = drawn.list.get();
        let begins = f32::from(list.top()) + arrival.begins(list);
        // Its light lies on it and not over the list: the one that comes rises over both.
        let light = light::on_neighbour(arrival, near, begins, &rail.t);
        let row = div().relative().flex_none().top(px(near.gives.now)).child(row);
        row.children(light.map(|light| light.absolute().top_0().left_0().size_full()))
            .child(super::super::onboarding::probe(&near.at))
            .into_any_element()
    }

    /// How large the picture of project `id` is, from 1, and whether its name is on its way to the
    /// head: nothing is written there then.
    pub(super) fn head_comes(&self, id: &str, rail: &Rail) -> (f32, bool) {
        let now = self.sidebar.arrivals.now.borrow();
        let now = now.as_ref().filter(|arrival| rail.keys && arrival.project == id);
        now.map_or((1.0, false), |arrival| (arrival.pop.now.max(0.0), arrival.name_flies()))
    }

    /// The room its box takes by now, in the box's place, with `panes` rows under its head.
    pub(super) fn arrival_room(&self, panes: usize) -> Option<AnyElement> {
        let drawn = &self.sidebar.arrivals;
        let now = drawn.now.borrow();
        let arrival = now.as_ref()?;
        let tall = arrival.goal(panes, drawn.list.get()).map_or(0.0, |goal| goal.h);
        let tall = arrival.room(tall);
        let room = div().relative().flex_none().h(px(tall.max(0.0))).mb(px(tall.min(0.0)));
        Some(room.child(super::super::onboarding::probe(&arrival.room_at)).into_any_element())
    }

    /// What is drawn over the list while a project comes: what stood there, going, and the project's
    /// box with its `rows` between the place it comes from and its own.
    pub(super) fn arriving(
        &self,
        rows: Vec<AnyElement>,
        panes: &[PaneId],
        here: bool,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = &rail.t;
        let drawn = &self.sidebar.arrivals;
        let now = drawn.now.borrow();
        let Some(arrival) = now.as_ref() else { return Vec::new() };
        let Some(goal) = arrival.goal(panes.len(), drawn.list.get()) else { return Vec::new() };
        let p = arrival.flies.now;
        let goes = 1.0 - smooth(0.0, 0.45, p);
        let mut all = Vec::new();
        if arrival.first && goes > 0.0 {
            let none = At { x: LIST_PAD, y: 0.0, w: goal.w, h: 0.0 };
            let none = none.place(div()).opacity(goes).child(self.no_projects(t, cx));
            all.push(none.into_any_element());
        }
        if let Some(from) = arrival.from.as_ref().filter(|_| arrival.whole && goes > 0.0) {
            let head = row_in("other-tabs-went", Inset::PROJECT, None, rail)
                .h(px(HEAD_H))
                .child(others_tile(t))
                .child(heads(name("Other tabs".into(), &Cut::default(), false, t)));
            let went = boxed(rail, false, vec![head.into_any_element()]);
            all.push(from.others.place(went).opacity(goes).into_any_element());
        }
        let own = arrival.own_row(panes);
        let (at, top) = arrival.now(goal, own_y(own));
        // The name stood over the row of the pane, whose own comes as that is on its way.
        let comes = smooth(0.35, 0.95, p);
        let rows = rows.into_iter().enumerate().map(|(at, row)| match arrival.from {
            // The head: what it says stands there as it is, but for its name.
            Some(_) if at == 0 => row,
            _ => div().flex_none().opacity(comes).child(row).into_any_element(),
        });
        let rows = div()
            .absolute()
            // Its line is inside of it.
            .left(px(goal.x - at.x - 1.0))
            .top(px(top - at.y - 1.0))
            .w(px(goal.w))
            .p(px(EDGE))
            .flex()
            .flex_col()
            .children(rows)
            .child(super::super::onboarding::probe(&arrival.rows_at));
        let lift = arrival.lift.now.clamp(0.0, 1.0);
        let ground = if rail.filled { t.text.with_alpha(0.05) } else { t.bg };
        // The row it was is filled, where its tab is the one in front.
        let row = arrival.from.as_ref().filter(|_| here).and_then(|_| tab_fill(true, t, cx));
        let ground = row.map_or(ground, |row| ground.mix(row, smooth(0.0, 0.9, p)));
        let mut line = hsla(t.box_line(here));
        line.a *= p.clamp(0.0, 1.0);
        let mut shadow = trunkr_ui::shadow(tokens::SHADOW_POPOVER);
        // On a light ground it would lie there like dirt.
        shadow.color.a *= if t.is_light() { lift * 0.4 } else { lift };
        let round = lerp(tokens::RADIUS_SM, tokens::RADIUS_MD, p.clamp(0.0, 1.0));
        let card = At { y: at.y - RISE * lift, ..at }
            .place(div())
            .debug_selector(|| "arriving".into())
            .overflow_hidden()
            .rounded(trunkr_ui::rpx(round))
            .border_1()
            .border_color(line)
            .bg(hsla(ground))
            .shadow(vec![shadow])
            .when(arrival.from.is_none() && !arrival.was_cloned, |d| d.opacity(smooth(0.0, 0.5, p)))
            .child(
                light::in_card(arrival, (at.w, at.h), t)
                    .absolute()
                    .top(px(-1.0))
                    .left(px(-1.0))
                    .size_full(),
            )
            .child(rows);
        all.push(card.into_any_element());
        all
    }

    /// The `loose` tabs in the box of "Other tabs", and the room the ones that left still take.
    pub(super) fn slots(&self, loose: &[usize], rail: &Rail) -> Vec<Slot> {
        let now = self.sidebar.arrivals.now.borrow();
        let now = now.as_ref().filter(|_| rail.keys);
        let mut left = loose.to_vec();
        let mut slots = Vec::new();
        if let Some((arrival, from)) = now.and_then(|now| Some((now, now.from.as_ref()?))) {
            for (key, tall) in &from.tabs {
                let at = left.iter().position(|&index| self.tabs.tab_key(index) == Some(*key));
                slots.push(match at {
                    Some(at) => Slot::Tab(left.remove(at)),
                    None => Slot::Room(tall * (1.0 - arrival.room.now).max(0.0)),
                });
            }
        }
        slots.extend(left.into_iter().map(Slot::Tab));
        slots
    }

    /// How much of the rows of "Other tabs" is still there: they fold as the user leaves them with
    /// the tab.
    pub(super) fn others_fold(&self, rail: &Rail) -> Option<(f32, f32)> {
        let now = self.sidebar.arrivals.now.borrow();
        let arrival = now.as_ref().filter(|_| rail.keys)?;
        let tall = arrival.from.as_ref()?.others.h - 2.0 * EDGE - HEAD_H;
        let left = (1.0 - arrival.room.now).clamp(0.0, 1.0);
        Some((tall.max(0.0) * left, left))
    }

    /// How far "Just start" is there: it comes once the box over it is out of the way. Under a
    /// project that was added or cloned to others it stood before.
    pub(super) fn begin_shows(&self, rail: &Rail) -> f32 {
        let now = self.sidebar.arrivals.now.borrow();
        let is_new = |arrival: &&Arrival| arrival.from.is_some() || arrival.first;
        let now = now.as_ref().filter(|arrival| rail.keys && arrival.whole).filter(is_new);
        now.map_or(1.0, |arrival| smooth(0.55, 1.0, arrival.room.now))
    }
}

impl Arrival {
    /// Which of the rows under the head is that of the pane it came from.
    fn own_row(&self, panes: &[PaneId]) -> usize {
        let first = self.from.as_ref().map(|from| from.first);
        first.and_then(|first| panes.iter().position(|&id| id == first)).unwrap_or(0)
    }
}

/// How far down in a box its row `own` begins, of those under its head.
fn own_y(own: usize) -> f32 {
    EDGE + HEAD_H + PANE_H * own as f32
}

/// The picture of an arriving project, `large` as much as its place.
pub(super) fn popping(picture: Div, large: f32) -> Div {
    let place = div().flex().flex_none().items_center().justify_center();
    let side = project_picture::SIDE;
    let picture = picture.size(px(side * large)).text_size(px(tokens::UI_FONT_XS * large));
    place.size(px(side)).child(picture)
}
