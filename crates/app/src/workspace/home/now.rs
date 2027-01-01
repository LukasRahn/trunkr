//! What goes on now, first on Home: who needs the user, the longest wait first and with the question,
//! then who works, then what got done since the user looked there last. The first question stands
//! open and is answered here: it is the card its pane has, with the same guards
//! (`super::super::agent_asks`, `crate::chat_pane::ask`). What a program asks on its terminal's screen
//! is shown, and answered there. A row leads to its pane.
//!
//! What stands here is no message besides ([`Workspace::home_lists`]).

use std::collections::HashMap;

use gpui::{
    AnyElement, App, Context, Div, Entity, MouseButton, MouseDownEvent, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::home::said_in_a_line;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_pulse::display::{age, done_line};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::wait::wait_kind_of;
use trunkr_ui::{
    Button, ButtonVariant, HoverLook, MenuFamily, Size, Tip, hovering, hsla, mono_ms, open_menu,
};

use super::super::Workspace;
use super::super::come_back::{Came, Since};
use super::super::pulse::state_mark;
use super::super::sidebar::{BUTTON, ROW, row_button, swap};
use super::{CLEAR, HEADING, Home, day, line, section_title, small, starting};
use crate::chat_pane::ChatView;
use crate::icons::{self, PaneMark, icon};
use crate::pane::Glance;
use crate::theme::frame;

/// So many rows stand there until the user asks for the rest, and so many of them are kept for what
/// got done, however many work.
const ROWS: usize = 6;
const ROWS_DONE: usize = 3;
const ROW_HEIGHT: f32 = 34.0;
/// The most the place of an agent takes of its row.
const PLACE: f32 = 240.0;
/// The most a question takes of a wide page.
const QUESTION_WIDTH: f32 = 640.0;
/// How many lines of a terminal's screen show with what it asks, and how large they are.
const SCREEN_LINES: usize = 14;
const SCREEN_FONT: f32 = 11.5;
/// Tells a button's tooltip from the button, both by their pane.
const TIP_OF: PaneId = 1 << 62;
/// The states in the order of the list.
const ORDER: [AgentState; 3] = [AgentState::NeedsYou, AgentState::Working, AgentState::Done];

/// Which question stands open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Opened {
    /// The first of those there are.
    #[default]
    First,
    /// The user folded it up.
    Nothing,
    /// The user opened this pane's: until it is answered.
    This(PaneId),
}

impl Opened {
    fn of(self, askers: &[PaneId]) -> Option<PaneId> {
        match self {
            Opened::Nothing => None,
            Opened::This(pane) if askers.contains(&pane) => Some(pane),
            _ => askers.first().copied(),
        }
    }
}

/// What an agent asks, and how it is answered.
enum Question {
    /// On a card of the window's.
    Card,
    Chat(Entity<ChatView>),
    /// On its terminal's screen, and only there; `None`: that shows nothing yet.
    Screen(Option<Box<Glance>>),
}

/// An agent in the list.
pub(in crate::workspace) struct NowRow {
    pub(in crate::workspace) id: PaneId,
    pub(in crate::workspace) state: AgentState,
    name: SharedString,
    place: String,
    icon: PaneMark,
    pub(in crate::workspace) line: String,
    /// How long its state has held, in ms.
    held: Option<u64>,
    /// "Go on" helps it.
    pub(in crate::workspace) may_go_on: bool,
    can_wait: bool,
    /// It asks something that can stand open here.
    asks: bool,
}

/// Whose row stands where: the longest wait first, whoever works in the order they began, and what
/// got done last before the rest.
fn in_order(rows: &mut [NowRow]) {
    let rank = |state| ORDER.iter().position(|s| *s == state);
    rows.sort_by_key(|row| {
        let held = row.held.unwrap_or(0) as i64;
        let long = if row.state == AgentState::Done { held } else { -held };
        (rank(row.state), long, row.id)
    });
}

/// The rows that stand there while the others are folded up: whoever needs the user, and of the
/// others both kinds. `states` are those of all rows, in their order; one more than [`ROWS`] is no
/// longer than the line that would stand for it.
fn folded(states: &[AgentState]) -> Vec<usize> {
    if states.len() <= ROWS + 1 {
        return (0..states.len()).collect();
    }
    let count = |of: AgentState| states.iter().filter(|state| **state == of).count();
    let needs = count(AgentState::NeedsYou).min(ROWS);
    let left = ROWS - needs;
    let work = count(AgentState::Working);
    let done = count(AgentState::Done).min(left.saturating_sub(work).max(ROWS_DONE)).min(left);
    let mut room = ORDER.map(|state| match state {
        AgentState::NeedsYou => needs,
        AgentState::Done => done,
        _ => left - done,
    });
    let shows = |state: &AgentState| {
        let room = &mut room[ORDER.iter().position(|of| of == state)?];
        *room = room.checked_sub(1)?;
        Some(())
    };
    let shown: Vec<bool> = states.iter().map(shows).map(|shows| shows.is_some()).collect();
    (0..states.len()).filter(|at| shown[*at]).collect()
}

fn capital(words: &str) -> String {
    let mut chars = words.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    first + chars.as_str()
}

impl Workspace {
    /// Whether Home lists the agents now: what it says of them is no message besides. It steps aside
    /// for a search.
    pub(in crate::workspace) fn home_lists(&self, cx: &App) -> bool {
        self.on_home()
            && !starting(self, cx)
            && self.home.read(cx).query(cx).trim().is_empty()
            && self.open.settings.is_none()
    }

    /// Home comes up: what its list says of an agent is no message any more.
    pub(in crate::workspace) fn home_says_it(&mut self, cx: &mut Context<Self>) {
        if !self.home_lists(cx) {
            return;
        }
        let listed: Vec<PaneId> = self.now_rows(cx).into_iter().map(|row| row.id).collect();
        for id in listed {
            if self.messages.stack.listed_pane(&leaf_id(id), mono_ms()) {
                self.message_gone();
            }
        }
    }

    /// The pane whose question stands open on Home.
    pub(in crate::workspace) fn home_opens(&self, cx: &App) -> Option<PaneId> {
        self.home_lists(cx).then(|| self.home.read(cx).opened.of(&self.askers(cx))).flatten()
    }

    /// The panes with a question Home can show: first those with one that is answered here, the
    /// longest wait first.
    fn askers(&self, cx: &App) -> Vec<PaneId> {
        let needing = self.needing(mono_ms(), cx);
        let asking = needing.into_iter().filter(|&id| self.asks_on_home(id, cx));
        let (here, there): (Vec<_>, Vec<_>) = asking.partition(|&id| self.answered_here(id, cx));
        [here, there].concat()
    }

    fn asks_on_home(&self, id: PaneId, cx: &App) -> bool {
        self.answered_here(id, cx) || self.screen_asks(id, cx)
    }

    fn answered_here(&self, id: PaneId, cx: &App) -> bool {
        self.has_card_for_home(id) || self.asking_chat(id, cx).is_some()
    }

    /// The chat of pane `id` while it asks something that can be answered outside it. One in a window
    /// of its own shows that there.
    fn asking_chat(&self, id: PaneId, cx: &App) -> Option<Entity<ChatView>> {
        let chat = self.chats.get(&id).filter(|_| self.tabs.tab_of(id).is_some())?;
        chat.read(cx).can_ask_elsewhere().then(|| chat.clone())
    }

    /// Whether pane `id`'s program asks something on its screen.
    fn screen_asks(&self, id: PaneId, cx: &App) -> bool {
        !self.chats.contains_key(&id)
            && self.waits_words(id).is_none()
            && !self.failover_holds(id, cx)
            && wait_kind_of(self.pulse_of(id, cx).as_ref()).is_some()
    }

    fn question_on_home(&self, id: PaneId, cx: &App) -> Option<Question> {
        if self.has_card_for_home(id) {
            return Some(Question::Card);
        }
        if let Some(chat) = self.asking_chat(id, cx) {
            return Some(Question::Chat(chat));
        }
        let view = self.panes.get(&id).filter(|_| self.screen_asks(id, cx))?.view.read(cx);
        Some(Question::Screen(view.glance(SCREEN_LINES).map(Box::new)))
    }

    /// The agents Home lists, in its order.
    pub(in crate::workspace) fn now_rows(&self, cx: &App) -> Vec<NowRow> {
        let now = mono_ms();
        let mut came: HashMap<PaneId, Came> =
            self.since_restart(cx).into_iter().map(|one| (one.id, one)).collect();
        let mut rows = Vec::new();
        for id in self.panes.keys().copied() {
            let came = came.remove(&id).filter(|_| self.put_off(id).is_none());
            let of_came = |one: &Came| match one.since {
                Since::Waits(_) => AgentState::NeedsYou,
                Since::GoesOn => AgentState::Working,
                Since::Done => AgentState::Done,
            };
            let state = self.state_shown(id, cx).or_else(|| came.as_ref().map(of_came));
            // What a helper got done is for the agent that started it.
            let ours =
                |state: &AgentState| *state != AgentState::Done || !self.reports_to_agent(id, cx);
            let Some(state) = state.filter(ours) else { continue };
            rows.push(NowRow {
                id,
                state,
                name: self.pane_label(id, cx),
                place: self.place_label(id, cx),
                icon: self.pane_mark(id, cx),
                line: self.now_line(id, state, came.as_ref(), cx),
                held: self.held_ms(id, now),
                may_go_on: came.is_some_and(|one| one.may_go_on),
                can_wait: self.can_wait(id, cx),
                asks: state == AgentState::NeedsYou && self.asks_on_home(id, cx),
            });
        }
        in_order(&mut rows);
        rows
    }

    /// What pane `id`'s row says of its `state`: what it asks, what it does, or its last words.
    fn now_line(&self, id: PaneId, state: AgentState, came: Option<&Came>, cx: &App) -> String {
        let doing = || self.pane_doing(id, cx).map(|doing| capital(&doing));
        let waits = || match &came?.since {
            Since::Waits(line) if **line != *state.word() => Some(line.to_string()),
            _ => None,
        };
        let chat = self.chats.get(&id).map(|chat| chat.read(cx));
        match state {
            AgentState::NeedsYou => {
                let asks = self.question_of(id).map(|(asks, _)| asks);
                asks.or_else(|| chat?.asks_what()).or_else(waits).or_else(doing)
            }
            AgentState::Working => match came {
                Some(Came { since: Since::GoesOn, .. }) => {
                    let doing = doing().filter(|_| self.agent_works(id, cx));
                    Some(doing.map_or("Goes on".into(), |doing| format!("Goes on: {doing}")))
                }
                _ => doing(),
            },
            AgentState::Done => {
                let said =
                    chat.and_then(|chat| chat.last_said()).or_else(|| self.said_today(id, cx));
                let said = said.and_then(|said| said_in_a_line(&said));
                let went = came.is_some().then(|| "Went on, and is done".to_owned());
                let took = || {
                    let info = self.pulse_of(id, cx)?;
                    Some(done_line(info.dur.as_deref()))
                };
                said.or(went).or_else(took)
            }
        }
        .unwrap_or_else(|| state.word().to_owned())
    }

    /// The user has read on Home how the agents in `done` got on.
    fn read_on_home(&mut self, done: &[PaneId], cx: &mut Context<Self>) {
        for &id in done {
            self.pane_seen(id, true, cx);
        }
        cx.notify();
    }
}

impl Home {
    /// The list, or nothing while there is nobody to speak of.
    pub(super) fn render_now(
        &mut self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let ws = self.workspace.upgrade()?;
        let rows = ws.read(cx).now_rows(cx);
        if rows.is_empty() {
            return None;
        }
        // Not `home_opens`: that reads this Home, which is busy with its own frame.
        let open = self.opened.of(&ws.read(cx).askers(cx));
        // Until it is answered: one that is read must not give way to another.
        if let Some(id) = open {
            self.opened = Opened::This(id);
        }
        let states: Vec<AgentState> = rows.iter().map(|row| row.state).collect();
        let mut folded = folded(&states);
        // The question that stands open is in sight, however many wait for longer.
        let asks = rows.iter().position(|row| Some(row.id) == open);
        folded.extend(asks.filter(|at| !folded.contains(at)));
        folded.sort();
        let more = rows.len() - folded.len();
        let shown = if self.all_now { (0..rows.len()).collect() } else { folded };
        let mut list = div().flex().flex_col();
        for row in shown.iter().map(|at| &rows[*at]) {
            let id = row.id;
            let drawn = self.now_row(row, open == Some(id), width, t, cx);
            list = list.child(self.glides.part(format!("now-{id}"), drawn));
            if open == Some(id)
                && let Some(question) = self.question(&ws, id, t, cx)
            {
                list = list.child(self.glides.part(format!("now-asks-{id}"), question));
            }
        }
        let more = (more > 0).then(|| self.more_line(more, t, cx));
        Some(
            div()
                .debug_selector(|| "home-now".into())
                .track_focus(&self.now)
                .tab_group()
                .tab_index(2)
                .flex()
                .flex_col()
                .flex_none()
                .mb(px(tokens::SPACE_LG))
                .child(self.now_title(&rows, t, cx))
                .child(list)
                .children(more.map(|more| self.glides.part("now-more", more))),
        )
    }

    /// "Now", how many there are of each, and what can be done for all of them.
    fn now_title(&self, rows: &[NowRow], t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let dot = frame(cx).status_dot;
        let counts = ORDER.into_iter().filter_map(|state| {
            let n = rows.iter().filter(|row| row.state == state).count();
            let says = match (state, n) {
                (_, 0) => return None,
                (AgentState::NeedsYou, 1) => "1 needs you".to_owned(),
                (AgentState::NeedsYou, n) => format!("{n} need you"),
                (AgentState::Working, 1) => "1 works".to_owned(),
                (AgentState::Working, n) => format!("{n} work"),
                (AgentState::Done, n) => format!("{n} done since you last looked"),
            };
            let count = div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(state_mark(state, t.bg, dot, t))
                .child(n.to_string());
            Some(Tip::new(("home-now-count", state as usize), says, count))
        });
        let waiting = rows.iter().filter(|row| row.may_go_on).count();
        let go = (waiting > 1).then(|| {
            let ws = self.workspace.clone();
            let go = Button::new("home-now-go-all", "Go on with all")
                .variant(ButtonVariant::Text)
                .on_press(move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.go_on_all(window, cx));
                });
            div().debug_selector(|| "home-now-go-all".into()).flex_none().child(go)
        });
        let done = rows.iter().filter(|row| row.state == AgentState::Done).map(|row| row.id);
        let done: Vec<PaneId> = done.collect();
        let clear = (!done.is_empty()).then(|| {
            let ws = self.workspace.clone();
            let clear = Button::new("home-now-clear", "Clear done")
                .variant(ButtonVariant::Text)
                .on_press(move |_, _, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.read_on_home(&done, cx));
                });
            div().debug_selector(|| "home-now-clear".into()).flex_none().child(clear)
        });
        section_title("Now", None, t)
            .child(div().flex().ml(px(12.0)).gap(px(tokens::SPACE_MD)).children(counts))
            .child(div().flex_1())
            .child(div().flex().gap(px(tokens::SPACE_MD)).children(go).children(clear))
    }

    /// The line that stands for the `more` rows that do not show, or folds them up again.
    fn more_line(&self, more: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let says = match self.all_now {
            true => "Fewer".to_owned(),
            false => format!("{more} more"),
        };
        super::fold_line("home-now-more", says, self.all_now, HEADING, t, cx)
            .on_press(
                tokens::RADIUS_SM,
                cx.listener(|this, _, _, cx| {
                    this.all_now = !this.all_now;
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// An agent in one line: what it is called, over the names of the day's lanes, what it does or
    /// asks, where it is, for how long, and its mark. While the pointer is on the row, what can be
    /// done with it stands in place of the time. One that needs the user stands out.
    fn now_row(
        &self,
        row: &NowRow,
        open: bool,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, state) = (row.id, row.state);
        let needs = state == AgentState::NeedsYou;
        let narrow = width < day::NARROW;
        let place = Some(row.place.clone()).filter(|p| !p.is_empty() && **p != *row.name);
        let place = place.filter(|_| !narrow).map(|place| {
            line(("home-now-place", id), place, tokens::UI_FONT_XS, t.text_faint)
                .flex_none()
                .max_w(px(PLACE))
        });
        let name = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            // Where there is little room the name takes only its own: what the agent does is what is
            // read here.
            .map(|d| {
                let wide = px(day::name_width(width) - tokens::SPACE_SM);
                if narrow { d.max_w(wide) } else { d.w(wide) }
            })
            .child(div().flex_none().child(row.icon.draw_own(tokens::ICON, t.text_dim, t)))
            .child(
                line(("home-now-name", id), row.name.clone(), tokens::UI_FONT_SM, t.text)
                    .min_w(px(0.0)),
            );
        let does = if needs { t.text } else { t.text_dim };
        let does = line(("home-now-line", id), row.line.clone(), tokens::UI_FONT_SM, does);
        let held = row.held.filter(|_| !row.may_go_on).map(|ms| small(age(ms), t.text_faint));
        let acts = self.now_acts(row, t);
        // As wide in every row, and one that asks has a button more beside it: the places stand in line.
        let room = if row.asks { BUTTON } else { 2.0 * BUTTON + tokens::SPACE_MD };
        let right = match acts.is_empty() {
            true => div().flex().flex_none().justify_end().min_w(px(room)).children(held),
            false => {
                let acts = div().flex().gap(px(2.0)).children(acts);
                swap(room, div().children(held), acts)
            }
        };
        let ws = self.workspace.clone();
        let go = row.may_go_on.then(|| {
            let ws = ws.clone();
            let go = Button::new(("home-now-go", id), "Go on").size(Size::Compact).on_press(
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.go_on(id, window, cx));
                },
            );
            let go = Tip::new(("home-now-go-tip", id), "It looks at what is done first", go);
            own_click(format!("home-now-go-{id}")).child(go)
        });
        let fold = row.asks.then(|| self.fold_button(id, open, t, cx));
        let dot = frame(cx).status_dot;
        let mark = state_mark(state, if needs { t.bg_elev } else { t.bg }, dot, t);
        let mark = match self.workspace.upgrade() {
            Some(ws) => {
                let says = ws.read(cx).mark_tip(id, cx);
                Tip::new(("home-now-mark", id), says, mark).flex_none().into_any_element()
            }
            None => mark,
        };
        let menu_of = ws.clone();
        let ground = if needs { t.bg_elev } else { CLEAR };
        let hover = if needs { t.hover_on(ground) } else { crate::ground::hover(t, cx) };
        let row = div()
            .id(("home-now", id))
            .debug_selector(move || format!("home-now-{id}"))
            .group(ROW)
            .relative()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .h(px(ROW_HEIGHT))
            .when(needs, |d| d.mb(px(tokens::SPACE_XS)))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(ground))
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                let items = menu_of.update(cx, |ws, cx| ws.row_menu_items(id, e.position, cx));
                if let Ok(items) = items {
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }
            })
            .child(name)
            .child(
                div()
                    .debug_selector(move || format!("home-now-line-{id}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .child(does),
            )
            .children(place)
            .child(div().h(px(BUTTON)).flex().items_center().child(right))
            .children(go)
            .children(fold)
            .child(mark);
        hovering(("home-now", id), row, HoverLook::bg(ground, hover))
            .on_press(tokens::RADIUS_SM, move |_, window, cx| {
                let _ = ws.update(cx, |ws, cx| ws.show_pane_of(&leaf_id(id), window, cx));
            })
            .into_any_element()
    }

    /// What can be done with an agent beside going there.
    fn now_acts(&self, row: &NowRow, t: &ChromeTheme) -> Vec<AnyElement> {
        let id = row.id;
        let act =
            |name: &'static str,
             glyph: &'static [u8],
             tip: &'static str,
             does: fn(&mut Workspace, PaneId, &mut Window, &mut Context<Workspace>)| {
                let ws = self.workspace.clone();
                let button = row_button((name, id), glyph, t)
                    .debug_selector(move || format!("{name}-{id}"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = ws.update(cx, |ws, cx| does(ws, id, window, cx));
                    });
                Tip::new((name, id | TIP_OF), tip, button).into_any_element()
            };
        let mut acts = Vec::new();
        if row.can_wait {
            acts.push(act("home-now-later", icons::GIT_HISTORY, "Later", Workspace::open_later));
        }
        if row.state == AgentState::Done {
            let seen = |ws: &mut Workspace, id, _: &mut Window, cx: &mut Context<Workspace>| {
                ws.read_on_home(&[id], cx)
            };
            acts.push(act("home-now-seen", icons::CHECK, "Seen", seen));
        }
        acts
    }

    /// Opens and folds what an agent asks.
    fn fold_button(&self, id: PaneId, open: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let chevron = icon(icons::CHEVRON, tokens::ICON).text_color(hsla(t.text_dim));
        let chevron = trunkr_ui::turn(("home-now-turn", id), chevron, open, std::f32::consts::PI);
        let button = div()
            .id(("home-now-open", id))
            .flex()
            .items_center()
            .justify_center()
            .size(px(BUTTON))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .child(chevron);
        let look = HoverLook::bg(CLEAR, t.button());
        let button = hovering(("home-now-open", id), button, look).on_press(
            tokens::RADIUS_XS,
            cx.listener(move |this, _, _, cx| {
                this.opened = if open { Opened::Nothing } else { Opened::This(id) };
                cx.notify();
            }),
        );
        let tip = if open { "Fold the question up" } else { "Show the question" };
        own_click(format!("home-now-open-{id}")).child(Tip::new(
            ("home-now-open-tip", id),
            tip,
            button,
        ))
    }

    /// What pane `id` asks, under its row, with the answers to it.
    fn question(
        &self,
        ws: &Entity<Workspace>,
        id: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let asks = ws.read(cx).question_on_home(id, cx)?;
        let card = match asks {
            Question::Card => ws.update(cx, |ws, cx| ws.card_on_home(id, cx))?,
            Question::Chat(chat) => chat.update(cx, |chat, cx| chat.ask_elsewhere(cx))?,
            Question::Screen(screen) => self.screen_question(id, screen.as_deref(), t, cx),
        };
        Some(
            div()
                // Each pane's card is one of its own: what was seen of one says nothing of the next in
                // its place, though both may be their agent's first question.
                .id(("home-now-asks", id))
                .debug_selector(move || format!("home-now-asks-{id}"))
                .track_focus(&self.question)
                .w_full()
                .pl(px(tokens::SPACE_SM + tokens::ICON + tokens::SPACE_SM))
                .pb(px(tokens::SPACE_MD))
                .child(div().w_full().max_w(px(QUESTION_WIDTH)).child(card)),
        )
    }

    /// The end of a terminal's screen, which has the question: a click leads there, to answer it.
    fn screen_question(
        &self,
        id: PaneId,
        screen: Option<&Glance>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ws = self.workspace.clone();
        let go = Button::new(("home-now-there", id), "Answer there").size(Size::Compact).on_press(
            move |_, window, cx| {
                let _ = ws.update(cx, |ws, cx| ws.show_pane_of(&leaf_id(id), window, cx));
            },
        );
        // Nothing is cut at a round corner: what lies there is round itself.
        let (round, alone) = (trunkr_ui::inner_rpx(tokens::RADIUS_MD), screen.is_none());
        div()
            .debug_selector(move || format!("home-now-screen-{id}"))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .border_1()
            .border_color(hsla(t.border))
            .overflow_hidden()
            // A screen with nothing on it yet has only the way there.
            .children(screen.map(|screen| {
                div()
                    .rounded_t(round)
                    .px(px(tokens::SPACE_MD))
                    .py(px(tokens::SPACE_SM))
                    .bg(hsla(screen.ground()))
                    .child(screen.draw(SCREEN_FONT, cx))
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p(px(tokens::SPACE_SM))
                    .rounded_b(round)
                    .map(|d| if alone { d.rounded_t(round) } else { d.border_t_1() })
                    .border_color(hsla(t.border))
                    .bg(hsla(t.bg_elev))
                    .child(div().debug_selector(move || format!("home-now-there-{id}")).child(go)),
            )
            .into_any_element()
    }
}

/// Holds a button in a row, whose own click it is not.
fn own_click(selector: String) -> Div {
    div()
        .debug_selector(move || selector)
        .flex_none()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod order {
    use super::*;

    #[test]
    fn the_first_question_stands_open_until_the_user_opens_another() {
        let askers = [3, 1, 2];
        assert_eq!(Opened::First.of(&askers), Some(3));
        assert_eq!(Opened::This(2).of(&askers), Some(2));
        assert_eq!(Opened::This(2).of(&[3, 1]), Some(3), "answered: on with the next one");
        assert_eq!((Opened::Nothing.of(&askers), Opened::First.of(&[])), (None, None));
    }

    #[test]
    fn what_got_done_shows_however_many_work() {
        use AgentState::{Done, NeedsYou, Working};
        let of = |needs: usize, works: usize, done: usize| {
            let states = [vec![NeedsYou; needs], vec![Working; works], vec![Done; done]].concat();
            let shown = folded(&states);
            assert!(shown.is_sorted());
            [NeedsYou, Working, Done].map(|of| shown.iter().filter(|at| states[**at] == of).count())
        };
        assert_eq!(of(1, 3, 3), [1, 3, 3], "one more takes no line");
        assert_eq!(of(1, 6, 1), [1, 4, 1]);
        assert_eq!(of(2, 9, 9), [2, 1, 3]);
        assert_eq!(of(0, 1, 9), [0, 1, 5]);
        assert_eq!(of(5, 4, 4), [5, 0, 1]);
        assert_eq!(of(9, 4, 4), [6, 0, 0]);
        assert_eq!(of(0, 12, 0), [0, 6, 0]);
    }

    #[test]
    fn who_waits_longest_is_first_and_what_got_done_last() {
        let row = |id, state, held| NowRow {
            id,
            state,
            name: "".into(),
            place: String::new(),
            icon: PaneMark::Icon(icons::AGENT),
            line: String::new(),
            held,
            may_go_on: false,
            can_wait: false,
            asks: false,
        };
        let (needs, works, done) = (AgentState::NeedsYou, AgentState::Working, AgentState::Done);
        let mut rows = [
            row(1, done, Some(90)),
            row(2, works, Some(5)),
            row(3, needs, Some(10)),
            row(4, done, Some(4)),
            row(5, works, None),
            row(6, needs, Some(700)),
            row(7, works, Some(50)),
        ];
        in_order(&mut rows);
        assert_eq!(rows.map(|row| row.id), [6, 3, 7, 2, 5, 4, 1]);
    }
}
