//! What the window tells the user: the messages, and the bell that keeps them
//! ([`trunkr_pulse::bell`]). [`Workspace::say`] is the one way in, [`say`] the same from any other
//! view. A message is for what comes without a click right before it, or long after
//! one; what answers a click is a flash. It never asks for a yes, its texts are cleaned and cut,
//! and a click only goes where the app itself pointed it ([`Target`]).
//!
//! They stand at the top right under the tab strip ([`Workspace::column_top`]), also on a page and
//! over Settings or a dialog, so an Undo is always in the same place: one card, and with more of
//! them a pile, the newest in front and an edge of each other under it. The pointer on it spreads
//! them out below each other ([`Laid`]). The one exception
//! is an agent's notice whose time runs ([`Workspace::notice_counts`]), as it must be readable all
//! that time: where something is in front of the panes, or it would lie on the row somebody types in
//! ([`Workspace::typing_rows`]), it is one line in the title bar, left of the bell
//! ([`Workspace::message_line`]). So is any message that finds no place beside the agents' questions;
//! without the room for that the bell alone lights up.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, MouseMoveEvent,
    Pixels, Point, SharedString, SystemNotification, Task, Transformation, Window, div, prelude::*,
    px, radians, relative,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{self, PaneId};
use trunkr_core::motion::Tween;
use trunkr_pulse::Channel;
use trunkr_pulse::bell::{self, Bell, Card, Column, Kind, Room, Stack, Target};
use trunkr_pulse::display::{Notice, age};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::wait::wait_kind_of;
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{
    Button, ButtonVariant, HoverLook, MarkShape, MenuFamily, MenuItem, Pressed, Size, Tip,
    cut_text, hovering, hsla, mono_ms, open_dropdown, shadow, ui_font,
};

use super::{ReopenTab, Workspace};
use crate::config::AppConfig;
use crate::icons::PaneMark;
use crate::window_chrome::TITLE_BAR_HEIGHT;
use crate::{find_bar, icons};

/// A message's width and the least it takes beside the side panel, its room from the edge, and the
/// one to what is over it.
pub(super) const WIDTH: f32 = 344.0;
const LEAST: f32 = 220.0;
const EDGE: f32 = 12.0;
/// How far from the window's right edge they stand: [`EDGE`] from that of the panes.
const RIGHT: f32 = 8.0 + EDGE;
pub(super) const GAP: f32 = Column::GAP;
/// How high the head of a document over the panes is, with its buttons.
const DOC_HEAD: f32 = 40.0;
/// The way in of the update's card.
pub(super) const MESSAGE_IN_MS: u64 = 180;
/// A message comes in from the right and leaves there: how long that takes, and how far.
const IN_MS: u64 = 380;
const OUT_MS: u64 = 220;
const IN_FROM: f32 = 40.0;
const SLIDE_IN: Curve = Curve::new(0.2, 0.9, 0.3, 1.0);
const SLIDE_OUT: Curve = Curve::new(0.42, 0.0, 1.0, 1.0);
/// A pile spreads out and closes up, and the next one comes to its front.
const SPREAD_MS: u64 = 200;
/// How far each one behind looks out under the one before it, and is narrower on both sides.
const PEEK: f32 = 8.0;
const PEEK_IN: f32 = 10.0;
/// So long a message that came up where another one was, or under the pointer, takes no press: it was
/// meant for what was there before.
const MEANT: Duration = Duration::from_millis(500);
/// The tile with the sign of what a message is about, and the sign in it.
const TILE: f32 = 34.0;
const SIGN: f32 = 18.0;
/// The bell's swing when an agent comes to need the user (#687).
const BELL_MS: u64 = 900;
/// A line this long may not fit its three rows, one with a button beside it: it shows whole on hover.
const LINE_FITS: usize = 90;
const LINE_FITS_BESIDE: usize = 58;
/// A button of this many characters stands under the line: beside it the line would have no room.
const WIDE_BUTTON: usize = 14;
/// The × of a message, and of its line in the title bar.
const CLOSE: f32 = 28.0;
const CLOSE_IN_LINE: f32 = 22.0;
/// A message's line in the title bar: the least it takes and the most, and its gap from the bell.
const BAR_LEAST: f32 = trunkr_core::header_fit::MESSAGE;
const BAR_MOST: f32 = 480.0;
/// The characters of a place's name that stand before what is said in the bell's list.
const HOME_FITS: usize = 20;
const BAR_GAP: f32 = trunkr_core::header_fit::MESSAGE_GAP;

/// The pane a message is about.
fn pane_of(target: &Target) -> Option<PaneId> {
    let Target::Pane(leaf) = target else { return None };
    layout::pane_of(leaf)
}

/// What a row of the bell says: its title, its line, and where the pane is.
type Said = (String, String, String);

/// What a message's button runs.
pub(super) type Run = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// Something to tell the user, for [`Workspace::say`] and [`say`]: a title that names what it is
/// about, and one short line.
pub struct Message {
    kind: Kind,
    title: String,
    line: String,
    /// What more there is to say, on hover.
    why: Option<String>,
    /// It happened by itself and needs nothing.
    brief: bool,
    target: Target,
    action: Option<(&'static str, Run)>,
    or: Vec<(&'static str, Run)>,
    key: Option<&'static str>,
    /// Only its button, its × and its key end it.
    asks: bool,
    sign: Option<&'static [u8]>,
}

impl Message {
    fn new(kind: Kind, title: impl Into<String>, line: impl Into<String>) -> Self {
        let (title, line) = (title.into(), line.into());
        let (why, target, action, or, key) = (None, Target::None, None, Vec::new(), None);
        let (brief, asks, sign) = (false, false, None);
        Message { kind, title, line, why, brief, target, action, or, key, asks, sign }
    }

    /// The icon of what it is about, for news: without one it is the bell ([`sign_of`]).
    pub fn sign(self, icon: &'static [u8]) -> Self {
        Message { sign: Some(icon), ..self }
    }

    pub fn news(title: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(Kind::News, title, line)
    }

    pub fn failed(title: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(Kind::Failed, title, line)
    }

    /// Pane `id` needs the user. It stands in the bell for as long as that lasts, not in its news.
    pub(super) fn waits(id: PaneId, title: impl Into<String>, line: impl Into<String>) -> Self {
        Self::new(Kind::NeedsYou, title, line).pane(id)
    }

    /// Agents need the user: the bell lists them one by one, not this.
    pub(super) fn of_who_waits(self) -> Self {
        Message { kind: Kind::NeedsYou, ..self }
    }

    /// Its title and its line.
    pub(super) fn words(&self) -> (String, String) {
        (self.title.clone(), self.line.clone())
    }

    /// `why` when the pointer is on its line.
    pub fn why(self, why: impl Into<String>) -> Self {
        Message { why: Some(why.into()), ..self }
    }

    /// It happened by itself and needs nothing: it goes after a look.
    pub fn brief(self) -> Self {
        Message { brief: true, ..self }
    }

    /// Where a click on it goes.
    pub fn at(self, target: Target) -> Self {
        Message { target, ..self }
    }

    /// It is about pane `id`: a click goes there, and the pointer on it points at the pane.
    pub fn pane(self, id: PaneId) -> Self {
        self.at(Target::Pane(layout::leaf_id(id)))
    }

    /// A button on it. News with one that leads nowhere answers what the user just did (Undo): the
    /// bell keeps none.
    pub fn action(
        self,
        label: &'static str,
        run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Self {
        Message { action: Some((label, Rc::new(run))), ..self }
    }

    /// One more button beside [`Self::action`]'s, quieter than that. Two are the most a message has
    /// the room for.
    pub(super) fn or(
        mut self,
        label: &'static str,
        run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Self {
        self.or.push((label, Rc::new(run)));
        self
    }

    /// It shows until [`Workspace::unsay`] with `key`, or its ×: what it says still holds.
    pub fn stays(self, key: &'static str) -> Self {
        Message { key: Some(key), ..self }
    }

    /// [`Self::stays`], also when the user looks at its pane, that runs anew, or the bell opens: it asks
    /// for a word, and nothing else has its button.
    pub(super) fn asks(self, key: &'static str) -> Self {
        Message { asks: true, ..self.stays(key) }
    }
}

/// [`Workspace::say`] from a view that is not the workspace, in any window: it shows in the main
/// window, after the update that says it (it may run inside the workspace's own). Without a
/// workspace (the gallery) its line is a flash in `window`.
pub fn say(window: &Window, cx: &mut App, m: Message) {
    match say_in_main(cx, m) {
        Some(m) if m.kind == Kind::Failed => trunkr_ui::flash_refused(window, cx, m.line),
        Some(m) => trunkr_ui::flash(window, cx, m.line),
        None => {}
    }
}

/// [`say`] where the window it is about may be closed. Without a workspace `m` comes back.
pub fn say_in_main(cx: &mut App, m: Message) -> Option<Message> {
    let Some(main) = cx.windows().into_iter().find_map(|w| w.downcast::<Workspace>()) else {
        return Some(m);
    };
    cx.defer(move |cx| {
        let _ = main.update(cx, |ws, _, cx| ws.say(m, cx));
    });
    None
}

/// What the button of the message with `title` and `line` offers was done without it: it goes.
pub fn done_elsewhere(cx: &mut App, title: String, line: String) {
    let Some(main) = cx.windows().into_iter().find_map(|w| w.downcast::<Workspace>()) else {
        return;
    };
    cx.defer(move |cx| {
        let _ = main.update(cx, |ws, _, cx| {
            if ws.messages.stack.drop_said(&title, &line, mono_ms()).is_some() {
                ws.message_gone();
                cx.notify();
            }
        });
    });
}

/// What the window keeps of its messages.
#[derive(Default)]
pub(super) struct Messages {
    pub(super) bell: Bell,
    pub(super) stack: Stack<Run>,
    /// The message the pointer is on.
    hover: Option<u64>,
    /// Where they were drawn last.
    pub(super) at: Rc<Cell<Bounds<Pixels>>>,
    /// How far down the window they stand while any shows.
    top: Cell<Option<f32>>,
    /// Which of them stands where from there down.
    column: Rc<RefCell<Column>>,
    /// How they lay in the last frame.
    laid: RefCell<Laid>,
    /// The message that came up where a press may be meant for something else, and when ([`MEANT`]).
    came: Cell<Option<(u64, Instant)>>,
    /// Whether the pointer left the window.
    left: Left,
    /// Where the bell was drawn last: for its list by key, and its place over Settings.
    bell_at: Rc<Cell<Bounds<Pixels>>>,
    /// When the next one goes, and what waits for that.
    timer: Option<(u64, Task<()>)>,
    /// The message that offers the tab closed last again.
    undo: Option<u64>,
    /// The message in the title bar and when it came up: it stays there for as long as it shows.
    lined: Cell<Option<(u64, u64)>>,
    /// Where that line was drawn last: the cat keeps clear of it.
    line_at: Rc<Cell<Bounds<Pixels>>>,
    /// The bell's list while it is open ([`trunkr_ui::OverlayHost::open_menu_id`]).
    list: Option<usize>,
    /// Every message is the title bar's, for a test of what one does there.
    #[cfg(test)]
    pub(super) barred: bool,
}

impl Messages {
    /// Where the message in the title bar begins, while one is there.
    pub(super) fn line_at(&self) -> &Rc<Cell<Bounds<Pixels>>> {
        &self.line_at
    }
}

/// Whether the pointer left the window: its last place in it says nothing any more. Where it never
/// was in the window (a scripted run moves one of its own) it left nothing.
#[derive(Default)]
struct Left {
    here: bool,
    /// Where it was last.
    at: Option<Point<Pixels>>,
}

impl Left {
    /// Takes whether the window has the pointer (`here`) and where that was last. Whether it left
    /// just now.
    fn look(&mut self, here: bool, at: Point<Pixels>) -> bool {
        let goes = std::mem::replace(&mut self.here, here) && !here;
        if goes {
            self.at = Some(at);
        } else if here {
            self.at = None;
        }
        goes
    }

    /// Whether the window's last word on the pointer, `at`, is from before it left.
    fn is_old(&self, at: Point<Pixels>) -> bool {
        self.at == Some(at)
    }
}

/// How the messages lay in the last frame: a pile, spread out, or on the way from one to the other.
struct Laid {
    /// 0 as a pile, 1 spread out.
    spread: Tween,
    /// Those that could be read, from the top down.
    whole: Vec<Drawn>,
    /// Those that lie or lay behind another one: they do not come in from the right again.
    behind: HashSet<Shown>,
    /// The one that came to the front when the one before it went.
    risen: Option<Shown>,
    /// Those that are on their way out.
    leaving: Vec<Leaving>,
}

impl Default for Laid {
    fn default() -> Self {
        let spread = Tween::at(1.0, Curve::EASE_OUT);
        let (whole, behind, leaving) = (Vec::new(), HashSet::new(), Vec::new());
        Laid { spread, whole, behind, risen: None, leaving }
    }
}

/// A message by its id and when it came up.
type Shown = (u64, u64);

/// A message as it was drawn last, for its way out.
#[derive(Clone)]
struct Drawn {
    shown: Shown,
    kind: Kind,
    sign: Option<&'static [u8]>,
    title: SharedString,
    said: String,
    /// Its buttons stood under the words.
    tall: bool,
    /// Where it stood in the window, and how high it was.
    top: f32,
    high: f32,
}

/// A message that went, or that another one covers now. Nothing of it can be pressed.
struct Leaving {
    was: Drawn,
    since: u64,
    /// It fades where it is, under the one that comes over it; else it goes to the right.
    covered: bool,
}

impl Laid {
    /// Takes how they lie now: `whole` can be read, `edges` lie behind the first of those. What is
    /// neither and could be read in the last frame leaves, over `ms`; with 0 it is just gone.
    fn take(&mut self, whole: Vec<Drawn>, edges: &[Shown], now: u64, ms: u64) {
        let is = |d: &Drawn, (id, _): Shown| d.shown.0 == id;
        // Alone until now, and a newer one came over it.
        let alone = self.whole.len() == 1;
        for was in self.whole.drain(..) {
            let covered = edges.iter().any(|&edge| is(&was, edge));
            let there = whole.iter().any(|d| is(d, was.shown));
            if ms > 0 && !there && (!covered || alone) {
                self.leaving.push(Leaving { was, since: now, covered });
            }
        }
        // A covered one is there until the one over it has come in.
        let lasts = |l: &Leaving| if l.covered { ms * IN_MS / OUT_MS } else { ms };
        self.leaving.retain(|l| now.saturating_sub(l.since) < lasts(l));
        let up = |shown: &Shown| edges.contains(shown) || whole.iter().any(|d| d.shown == *shown);
        self.behind.extend(edges);
        self.behind.retain(up);
        self.risen.take_if(|risen| !up(risen));
        self.whole = whole;
    }
}

/// The sign of a message and its colour: the state's own for what an agent did, a warning for a
/// failure, what it is about for other news.
fn sign_of(kind: Kind, own: Option<&'static [u8]>, t: &ChromeTheme) -> (&'static [u8], Rgba) {
    let icon = match kind {
        Kind::NeedsYou => icons::NAV_HELP,
        Kind::Done => icons::CHECK,
        Kind::Failed => icons::ALERT,
        Kind::News => own.unwrap_or(icons::BELL),
    };
    let colour = match kind {
        Kind::News if icon == icons::BRAND => icons::BRAND_COLOUR,
        Kind::News => t.text_dim,
        _ => mark_of(kind, t).1,
    };
    (icon, colour)
}

/// The sign in its tile, in a tone of its own colour.
fn tile(kind: Kind, own: Option<&'static [u8]>, t: &ChromeTheme) -> Div {
    let (icon, colour) = sign_of(kind, own, t);
    let ground = colour.mix(t.bg_elev, 0.16);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(TILE))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .bg(hsla(ground))
        .child(match icon == icons::BRAND {
            // In its own colours, as in the title bar.
            true => icons::mark(SIGN + 1.0),
            false => {
                div().child(icons::icon(icon, SIGN).text_color(hsla(colour.visible_on(ground))))
            }
        })
}

/// Where the messages stand: what is in it has its place from its top left.
fn messages_box(left: Pixels, top: f32, wide: f32) -> Div {
    div()
        .absolute()
        .left(left)
        .top(px(top))
        .w(px(wide))
        .font_family(ui_font())
        .line_height(relative(tokens::LINE_HEIGHT))
        .text_size(px(tokens::UI_FONT_SM))
}

/// How a message comes to where it is: from the right, to the front of its pile, or not at all.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    In,
    Up,
    None,
}

/// A message's card, empty.
fn sheet(t: &ChromeTheme) -> Div {
    div()
        .relative()
        .w_full()
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
        .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
}

/// What stands in a card: the tile, then the words.
fn beside_tile(tile: Div) -> Div {
    let row = div().flex().items_center().gap(px(12.0)).pl(px(13.0)).pr(px(10.0)).py(px(12.0));
    row.child(tile.self_start())
}

/// `was` on its way out, `top` px down in the column.
fn leaving(l: &Leaving, top: f32, t: &ChromeTheme, cx: &App) -> AnyElement {
    let was = &l.was;
    let words = |d: Div| d.min_w(px(0.0)).overflow_hidden();
    let title = words(div()).whitespace_nowrap().text_ellipsis().text_size(px(tokens::UI_FONT_MD));
    let title = title.debug_selector(|| "message-head-out".into());
    let title = title.font_weight(FontWeight::SEMIBOLD).child(was.title.clone());
    let dim = if was.title.is_empty() { t.text } else { t.text_dim };
    let line = words(div()).line_clamp(3).text_color(hsla(dim)).child(was.said.clone());
    let text = div().flex().flex_col().flex_1().min_w(px(0.0));
    let text = text.when(!was.title.is_empty(), |d| d.child(title));
    let text = text.when(!was.said.is_empty(), |d| d.child(line));
    // The words stay where they were: in the middle of the card, or over the buttons they had.
    let text = text.when(was.tall, |d| d.self_start());
    let row = beside_tile(tile(was.kind, was.sign, t)).h_full().pr(px(CLOSE + 10.0)).child(text);
    let el = sheet(t)
        .absolute()
        .left_0()
        .top(px(top))
        .h(px(was.high))
        .overflow_hidden()
        .text_color(hsla(t.text))
        .child(row);
    let name = if l.covered { "message-under" } else { "message-out" };
    let id = SharedString::from(format!("{name}-{}-{}", was.shown.0, l.since));
    if l.covered {
        let fades = motion::animation(cx, IN_MS, SLIDE_IN);
        return el.with_animation(id, fades, |el, d| el.opacity(1.0 - d)).into_any_element();
    }
    let goes = motion::animation(cx, OUT_MS, SLIDE_OUT);
    let out = |el: Div, d: f32| el.left(px(IN_FROM * d)).opacity(1.0 - d);
    el.with_animation(id, goes, out).into_any_element()
}

/// The mark of `kind`: a state's own, a square for a failure, a grey dot for other news.
fn mark_of(kind: Kind, t: &ChromeTheme) -> (MarkShape, Rgba) {
    match kind {
        Kind::NeedsYou => (MarkShape::Target, t.state(AgentState::NeedsYou.color())),
        Kind::Done => (MarkShape::Dot, t.state(AgentState::Done.color())),
        Kind::Failed => (MarkShape::Square, t.danger),
        Kind::News => (MarkShape::Dot, t.text_faint),
    }
}

/// The bell's angle `d` through its swing, in radians: three swings out to 16°, dying down to
/// rest where it began.
fn swing(d: f32) -> f32 {
    16f32.to_radians() * (1.0 - d) * (d * 3.0 * std::f32::consts::TAU).sin()
}

/// The title bar's colours under the dim of Settings or a dialog, for what is drawn over that.
fn dimmed(t: &ChromeTheme) -> ChromeTheme {
    let veil = trunkr_ui::backdrop();
    let [ground, hover] = [t.ground, t.hover].map(|colour| veil.over(colour));
    let text = t.text.readable_on(ground);
    ChromeTheme { ground, hover, text, text_dim: text, text_faint: text, ..*t }
}

/// Whether `high` px from `top` on keep clear of `taken` (tops and bottoms).
fn clear(top: f32, high: f32, taken: &[(f32, f32)]) -> bool {
    taken.iter().all(|&(from, to)| from >= top + high || to + GAP <= top)
}

/// The first place from `from` down where `high` px keep clear of `taken`, ending over `floor`.
fn free_top(from: f32, high: f32, floor: f32, taken: &[(f32, f32)]) -> Option<f32> {
    let mut taken = taken.to_vec();
    taken.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut top = from;
    for (start, end) in taken {
        if start < top + high {
            top = top.max(end + GAP);
        }
    }
    (top + high <= floor).then_some(top)
}

impl Workspace {
    /// Tells the user `m`: a message, and news in the bell.
    pub fn say(&mut self, m: Message, cx: &mut Context<Self>) {
        self.put(m, cx);
    }

    /// [`Self::say`], and the message's id.
    pub(super) fn put(&mut self, m: Message, cx: &mut Context<Self>) -> u64 {
        let now = mono_ms();
        let pane = pane_of(&m.target);
        let place = pane.map(|id| self.place_label(id, cx)).unwrap_or_default();
        let by_pane = pane.is_some_and(|id| *self.pane_label(id, cx) == *m.title);
        let listed = match m.kind {
            Kind::NeedsYou => false,
            Kind::News => m.action.is_none() || m.target != Target::None,
            Kind::Done | Kind::Failed => true,
        };
        let bell = &mut self.messages.bell;
        let entry = listed
            .then(|| bell.add(m.kind, m.target.clone(), &m.title, &place, &m.line, false, now));
        entry.filter(|_| by_pane).into_iter().for_each(|entry| bell.goes_by_pane(entry));
        let mut card = Card::new(m.kind, m.target, &m.title, &m.line);
        card.by_pane = by_pane;
        (card.why, card.brief) = (m.why, m.brief);
        card.action = m.action.map(|(label, run)| (label.to_owned(), run));
        card.or = m.or.into_iter().map(|(label, run)| (label.to_owned(), run)).collect();
        (card.key, card.asks) = (m.key.map(str::to_owned), m.asks);
        (card.sign, card.entry) = (m.sign, entry);
        cx.notify();
        self.show_message(card, now)
    }

    fn show_message(&mut self, card: Card<Run>, now: u64) -> u64 {
        self.messages.stack.show(card, now)
    }

    /// What the message kept as `key` said is over: it goes.
    pub fn unsay(&mut self, key: &str, cx: &mut Context<Self>) {
        let card = self.messages.stack.drop_key(key, mono_ms());
        if let Some(entry) = card.map(|card| card.entry) {
            entry.into_iter().for_each(|entry| self.messages.bell.read(entry));
            self.message_gone();
            cx.notify();
        }
    }

    /// Says `notice` about pane `id`'s agent on `channel`: the system's notification centre, or a
    /// message here. The bell keeps it whatever the channel, read if the user saw it happen; who
    /// needs the user is in its list for as long as that lasts.
    pub(super) fn raise(
        &mut self,
        id: PaneId,
        notice: Notice,
        channel: Option<Channel>,
        seen: bool,
        cx: &mut Context<Self>,
    ) {
        let title = self.pane_label(id, cx).to_string();
        self.raise_as((title, true), id, notice, channel, seen, cx);
    }

    /// [`Self::raise`] with a title of its own; `by_pane`: it is the pane's name, and goes with that.
    pub(super) fn raise_as(
        &mut self,
        (title, by_pane): (String, bool),
        id: PaneId,
        notice: Notice,
        channel: Option<Channel>,
        seen: bool,
        cx: &mut Context<Self>,
    ) {
        let now = mono_ms();
        let place = self.place_label(id, cx);
        let leaf = layout::leaf_id(id);
        let target = Target::Pane(leaf.clone());
        let bell = &mut self.messages.bell;
        let entry = (notice.kind != Kind::NeedsYou).then(|| {
            bell.add(notice.kind, target.clone(), &title, &place, &notice.line, seen, now)
        });
        entry.filter(|_| by_pane).into_iter().for_each(|entry| bell.goes_by_pane(entry));
        match channel {
            Some(Channel::Os) => self.notify_system(id, title, notice.line, cx),
            Some(Channel::InApp) => {
                let mut card = Card::new(notice.kind, target, &title, &notice.line);
                card.by_pane = by_pane;
                card.entry = entry;
                self.show_message(card, now);
            }
            None => {}
        }
        cx.notify();
    }

    /// What a message about `target` is titled: by its pane's name of now where `title` was that.
    fn title_now(&self, target: &Target, by_pane: bool, title: &str, cx: &App) -> SharedString {
        let pane = pane_of(target).filter(|&id| by_pane && self.leaf(id).is_some());
        pane.map_or_else(|| title.to_owned().into(), |id| self.pane_label(id, cx))
    }

    /// A system notification about pane `id`. It can show on a lock screen: names and one of the
    /// app's own lines, nothing an agent wrote. A newer one about the same pane replaces the older.
    pub(super) fn notify_system(&self, id: PaneId, title: String, line: String, cx: &mut App) {
        cx.show_system_notification(SystemNotification {
            tag: layout::leaf_id(id).into(),
            title: match self.home_of_pane(id, cx) {
                Some(home) => format!("{title} \u{b7} {home}").into(),
                None => title.into(),
            },
            body: line.into(),
            actions: Vec::new(),
        });
    }

    /// A tab or a pane called `name` was closed (`what`: "Tab closed"), and comes back with Undo. The
    /// message of the one closed before goes: its Undo would bring this one back.
    pub(super) fn say_closed(&mut self, what: &str, name: String, cx: &mut Context<Self>) {
        let undo = Message::news(what, name)
            .sign(icons::TABS)
            .action("Undo", |ws, window, cx| ws.reopen_tab(&ReopenTab, window, cx));
        self.offer_undo(undo, cx);
    }

    /// Says `undo` in the place of the one before.
    pub(super) fn offer_undo(&mut self, undo: Message, cx: &mut Context<Self>) {
        self.drop_undo();
        self.messages.undo = Some(self.put(undo, cx));
    }

    /// As a click on the Undo of the message about what closed.
    #[cfg(test)]
    pub(super) fn undo_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.messages.undo.expect("no Undo");
        let card = self.press_message(id, window, cx).expect("it is gone");
        let (_, run) = card.action.expect("no button");
        run(self, window, cx);
    }

    /// What its message offers is open again, or no longer the last one closed.
    pub(super) fn drop_undo(&mut self) {
        if let Some(id) = self.messages.undo.take() {
            self.messages.stack.take(id, mono_ms());
            self.message_gone();
        }
    }

    /// The user has been in pane `id`: what was said about it is read, what failed there once they
    /// `came` to it from elsewhere.
    pub(super) fn messages_seen(&mut self, id: PaneId, came: bool, cx: &mut Context<Self>) {
        let leaf = layout::leaf_id(id);
        let read = self.messages.bell.read_pane(&leaf);
        if self.messages.stack.seen_pane(&leaf, came, mono_ms()) {
            self.message_gone();
        } else if !read {
            return;
        }
        cx.notify();
    }

    /// Pane `id` closed: its messages go with it. A failure stays in the bell and leads nowhere.
    pub(super) fn forget_messages(&mut self, id: PaneId) {
        let leaf = layout::leaf_id(id);
        self.messages.bell.forget_pane(&leaf);
        if self.messages.stack.forget_pane(&leaf, mono_ms()) {
            self.message_gone();
        }
    }

    /// Pane `id` runs anew: what failed there is over.
    pub(super) fn messages_over(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let leaf = layout::leaf_id(id);
        self.messages.bell.read_pane(&leaf);
        if self.messages.stack.forget_pane(&leaf, mono_ms()) {
            self.message_gone();
            cx.notify();
        }
    }

    /// Whether no message shows for now: the start's screen lies over the window, or the bell's
    /// list is open, which says the same, or a list lies under what needs nothing from the user.
    fn messages_wait(&mut self, cx: &App) -> bool {
        let open = self.overlay.read(cx).open_menu_id();
        self.messages.list = self.messages.list.filter(|list| open == Some(*list));
        let visible = self.messages.stack.visible();
        let small = visible.iter().all(|card| card.brief && card.action.is_none() && !card.asks);
        self.boot == super::Boot::Showing
            || self.messages.list.is_some()
            || (self.open.list() && small && !visible.is_empty())
    }

    /// No message's time passes unseen: it stands while the window is behind another, or while none
    /// shows (`waits`).
    fn hold_messages(&mut self, waits: bool, window: &Window, cx: &mut Context<Self>) {
        self.messages.stack.hold(waits || !window.is_window_active(), mono_ms());
        let next = self.messages.stack.next_deadline();
        if next == self.messages.timer.as_ref().map(|(at, _)| *at) {
            return;
        }
        self.messages.timer = next.map(|at| {
            let wait = Duration::from_millis(at.saturating_sub(mono_ms()));
            let wake = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |ws, cx| ws.messages_due(at, cx));
            });
            (at, wake)
        });
    }

    /// The messages whose time ends `at` go. By their own deadline, not by the clock when the timer
    /// fires: one that fires a little early would leave them for good. News was in front of the
    /// user and is read, unless another message covered it; what an agent finished and what failed
    /// wait in the bell.
    fn messages_due(&mut self, at: u64, cx: &mut Context<Self>) {
        self.messages.timer = None;
        let stack = &self.messages.stack;
        let covered: Vec<u64> =
            stack.visible().iter().map(|c| c.id).filter(|&id| !stack.in_front(id)).collect();
        for card in self.messages.stack.expire(at.max(mono_ms())) {
            let seen = card.kind == Kind::News && !covered.contains(&card.id);
            if let Some(entry) = card.entry.filter(|_| seen) {
                self.messages.bell.read(entry);
            }
        }
        self.message_gone();
        cx.notify();
    }

    /// Takes message `id` away, clicked, closed or over, and returns it: it is read.
    pub(super) fn take_message(&mut self, id: u64, cx: &mut Context<Self>) -> Option<Card<Run>> {
        let card = self.messages.stack.take(id, mono_ms())?;
        if let Some(entry) = card.entry {
            self.messages.bell.read(entry);
        }
        self.message_gone();
        cx.notify();
        Some(card)
    }

    /// To where a message or a row of the bell points. A pane closed meanwhile is nowhere.
    fn go_to(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::None => {}
            Target::Pane(leaf) => self.show_pane_of(leaf, window, cx),
            Target::Page(name) => self.open_settings_page(name, window, cx),
            Target::About(id) => drop(super::about::ask_about(id, window, cx)),
            Target::Update => self.open_update_notice(cx),
            Target::Pull(folder) => self.show_pull_in(folder, window, cx),
        }
    }

    /// The pointer came on message `id`, or left it: its time stands, and an agent's points at its
    /// pane ([`Self::pointed_pane`]).
    fn hover_message(&mut self, id: u64, over: bool, cx: &mut Context<Self>) {
        self.messages.stack.hover(id, over, mono_ms());
        if over {
            self.messages.hover = Some(id);
        } else if self.messages.hover == Some(id) {
            self.messages.hover = None;
        }
        cx.notify();
    }

    /// A message gone from under the pointer sends no hover-out: nothing points at its pane any
    /// more.
    pub(super) fn message_gone(&mut self) {
        let visible = self.messages.stack.visible();
        let gone = self.messages.hover.is_some_and(|id| !visible.iter().any(|c| c.id == id));
        self.messages.hover.take_if(|_| gone);
    }

    /// The pane a card points at while the pointer is on it: an agent's question's (#557), or a
    /// message's while that is still up (#688). The other panes dim, its row in the sidebar lights.
    pub(super) fn pointed_pane(&self) -> Option<PaneId> {
        self.asked_pane().or_else(|| {
            let id = self.messages.hover?;
            let card = self.messages.stack.visible().into_iter().find(|c| c.id == id)?;
            let Target::Pane(leaf) = &card.target else { return None };
            self.open_pane_of(leaf)
        })
    }

    /// The messages: in their column, or one as a line in the title bar. A click goes where
    /// the message points and takes it away; its × only takes it away.
    pub(super) fn render_messages(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let waits = self.messages_wait(cx);
        if self.messages.left.look(window.is_window_hovered(), window.mouse_position())
            && let Some(id) = self.messages.hover.take()
        {
            // It sends no hover-out then either.
            self.messages.stack.hover(id, false, mono_ms());
            window.on_next_frame(|window, _| window.refresh());
        }
        self.messages.line_at.set(Default::default());
        let shown = if waits {
            None
        } else if self.messages_in_bar(cx) {
            self.message_in_line(t, window, cx)
        } else {
            self.messages_in_column(t, window, cx)
        };
        let shown = shown.or_else(|| {
            let (_, wide) = self.messages_column(window);
            self.messages.at.set(Default::default());
            self.messages.top.set(None);
            let mut laid = self.messages.laid.borrow_mut();
            // Another place has them, or none for now: they are not gone.
            if !self.messages.stack.visible().is_empty() || waits {
                *laid = Laid::default();
                return None;
            }
            laid.take(Vec::new(), &[], mono_ms(), motion::ms(cx, OUT_MS));
            let first = laid.leaving.iter().map(|l| l.was.top).reduce(f32::min)?;
            // Once more when the last one is out: nothing of it stays.
            window.on_next_frame(|window, _| window.refresh());
            let out = laid.leaving.iter().map(|l| leaving(l, l.was.top - first, t, cx));
            let left = px(self.messages_column(window).0);
            let out = messages_box(left, first, wide).children(out.collect::<Vec<_>>());
            Some(self.over_what_is_open(out, cx))
        });
        self.hold_messages(waits, window, cx);
        shown
    }

    /// `el` over an open list or dialog too.
    fn over_what_is_open(&self, el: Div, cx: &App) -> AnyElement {
        if self.veils(cx) {
            return gpui::deferred(el).with_priority(trunkr_ui::OVER_DIALOGS).into_any_element();
        }
        el.into_any_element()
    }

    /// Whether a message is the title bar's: an agent's notice counts down while something is in
    /// front of the panes, the overview shows, which no card is to cover, or the newest came up
    /// there.
    fn messages_in_bar(&self, cx: &App) -> bool {
        #[cfg(test)]
        if self.messages.barred {
            return true;
        }
        let front = self.page.is_some() || self.open.settings.is_some() || self.veils(cx);
        let lined = self.messages.lined.get();
        // One that waits for the user's word would stay a line for good.
        let stays = |c: &&Card<Run>| !c.asks && lined == Some((c.id, c.at));
        self.on_overview()
            || (front && self.notice_counts())
            || self.messages.stack.visible().last().is_some_and(stays)
    }

    /// Whether what is drawn after the messages is open: a list over the window or a dialog.
    fn veils(&self, cx: &App) -> bool {
        self.open.list() || self.overlay.read(cx).dialog_count() > 0
    }

    /// Whether one of the messages is an agent's notice, whose time runs while it can be read.
    fn notice_counts(&self) -> bool {
        let counts = |key: &str| self.question_read(key).is_some();
        self.messages.stack.cards().iter().any(|card| card.key.as_deref().is_some_and(counts))
    }

    /// The rows somebody types in: the active pane's cursor's, and that of the text with the keys.
    /// No agent's notice lies on them.
    fn typing_rows(&self, window: &Window, cx: &App) -> Vec<Bounds<Pixels>> {
        let under = self.doc_over();
        let pane = self.active_docked().filter(|_| !self.on_empty_place());
        let pane = pane.and_then(|id| self.panes.get(&id));
        let pane = pane.and_then(|pane| pane.view.read(cx).cursor_row());
        let pane = pane.filter(|row| !under.is_some_and(|doc| doc.intersects(row)));
        pane.into_iter().chain(self.overlay.read(cx).caret_row(window)).collect()
    }

    /// The messages at the top right, as many as there is room for beside the questions that stand
    /// there too: one card, or a pile that the pointer spreads out, the newest on top. While an
    /// agent's notice counts down they are always spread out, the newest last. Where they have no
    /// place beside the questions, or a notice would lie on a row somebody types in, one is a line
    /// in the title bar.
    fn messages_in_column(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let now = mono_ms();
        let room = Stack::<Run>::ROOM.saturating_sub(self.asks_stacked()).max(1);
        self.messages.stack.set_room(Room::Column(room), now);
        let (left, wide) = self.messages_column(window);
        // From where the column begins: a question answered over them leaves them where they are.
        let begins = px(self.column_top(left, left + wide, window, cx));
        let column = move |at: Bounds<Pixels>| {
            Bounds::from_corners(gpui::point(at.left(), begins.min(at.top())), at.bottom_right())
        };
        let at = self.messages.at.get();
        let mouse = window.mouse_position();
        let pointed =
            !at.is_empty() && !self.messages.left.is_old(mouse) && column(at).contains(&mouse);
        let counts = self.notice_counts();
        let mut ids: Vec<u64> = self.messages.stack.visible().iter().map(|card| card.id).collect();
        if !counts {
            ids.reverse();
        }
        self.messages.column.borrow_mut().settle(&ids, pointed);
        let front = *ids.first()?;
        let mut spots = self.messages.column.borrow().spots().to_vec();
        let high = self.messages.column.borrow().high();
        // As a pile: as high as the one in front, and what looks out under it.
        let one = spots.iter().find(|s| s.id == front).map_or(0.0, |s| s.high);
        let pile_high = one + (ids.len() - 1) as f32 * PEEK;
        let can_pile = ids.len() > 1 && !counts;
        let place = |high: f32| self.messages_top(left, wide, high, pointed, window, cx);
        // Spread out under the pointer, unless they would have to go elsewhere for that, or out of
        // the window.
        let spread = place(high);
        let pile = if can_pile { place(pile_high) } else { None };
        let floor = f32::from(window.viewport_size().height) - EDGE;
        let fits = pile
            .zip(spread)
            .is_some_and(|((pile, _), (top, _))| pile == top && top + high <= floor);
        let piled = can_pile && !(pointed && fits);
        if piled {
            // On each other they leave no room empty: the one in front stands at the top.
            let mut column = self.messages.column.borrow_mut();
            column.settle(&ids, false);
            spots = column.spots().to_vec();
        }
        let Some((top, waits)) = (if piled { pile } else { spread }) else {
            return self.message_in_line(t, window, cx);
        };
        let lies = if piled { pile_high } else { high };
        let lies = Bounds::new(gpui::point(px(left), px(top)), gpui::size(px(wide), px(lies)));
        let covers = |rows: &[Bounds<Pixels>]| rows.iter().any(|row| row.intersects(&lies));
        let makes_way = !pointed && counts;
        if makes_way && covers(&self.typing_rows(window, cx)) {
            return self.message_in_line(t, window, cx);
        }
        self.messages.top.set(Some(top));
        self.messages.stack.pile(piled, now);
        // One that was in the title bar stands here with the others now, and stays when they go.
        self.messages.lined.set(None);

        let shown = self.messages.stack.visible();
        let card = |id: u64| shown.iter().position(|card| card.id == id);
        let edges_of = |ids: &[u64]| -> Vec<Shown> {
            let behind = ids.iter().filter_map(|&id| card(id)).map(|at| shown[at]);
            behind.map(|card| (card.id, card.at)).collect()
        };
        let mut laid = self.messages.laid.borrow_mut();
        let was_pile = laid.spread.value(now) == 0.0;
        let was_many = laid.whole.len() > 1;
        if piled && !was_many {
            // The one that was there is covered at once: nothing was spread out before.
            laid.spread = Tween::at(0.0, Curve::EASE_OUT);
        } else {
            let to = if piled { 0.0 } else { 1.0 };
            laid.spread.retarget(to, now, motion::ms(cx, SPREAD_MS));
        }
        let open = laid.spread.value(now);
        let first = card(front).map(|at| (shown[at].id, shown[at].at));
        // The one before it went, from a pile: it comes up from under that.
        let is_new = laid.whole.first().is_some_and(|was| was.shown.0 != front);
        if was_pile && is_new && first.is_some_and(|first| laid.behind.contains(&first)) {
            laid.risen = first;
        }

        let mix = |a: f32, b: f32| a + (b - a) * open;
        let (mut whole, mut cards) = (Vec::new(), Vec::new());
        let mut down = 0.0;
        for spot in &spots {
            let place = down;
            down += spot.high + GAP;
            let Some(at) = card(spot.id) else { continue };
            let nth = ids.iter().position(|&id| id == spot.id).unwrap_or(0);
            if nth > 0 && open == 0.0 {
                continue;
            }
            // Behind another one its lower edge is where the pile shows it.
            let behind = (one + nth as f32 * PEEK - spot.high).max(0.0);
            let y = if nth == 0 { place } else { mix(behind, place) };
            let way = match (shown[at].id, shown[at].at) {
                it if laid.risen == Some(it) => Way::Up,
                it if laid.behind.contains(&it) => Way::None,
                _ => Way::In,
            };
            let stood = laid.whole.iter().find(|was| was.shown.0 == spot.id).map(|was| was.top);
            let is_here = |was: f32| (was - (top + y)).abs() < 1.0;
            // An agent's notice has a guard of its own, and its Cancel waits no longer than that.
            let covers = !counts && nth == 0 && y == 0.0 && !stood.is_some_and(is_here);
            let covers = covers && laid.whole.iter().any(|was| is_here(was.top));
            let (over, under) = (f32::from(mouse.x) - left, f32::from(mouse.y) - top - y);
            let under = (0.0..wide).contains(&over) && (0.0..spot.high).contains(&under);
            if covers || (stood.is_none() && way == Way::In && under) {
                self.messages.came.set(Some((spot.id, cx.background_executor().now())));
            }
            let more = if piled && nth == 0 { ids.len() - 1 } else { 0 };
            let (el, words) = self.message_card(at, shown[at], (way, more), t, cx);
            let (title, said, tall) = words;
            let (kind, sign, id) = (shown[at].kind, shown[at].sign, (shown[at].id, shown[at].at));
            let (top, high) = (top + y, spot.high);
            let drawn = Drawn { shown: id, kind, sign, title, said, tall, top, high };
            whole.push(drawn);
            let el = div().absolute().left_0().right_0().top(px(y)).child(el);
            cards.push(if nth == 0 { el } else { el.opacity(open) });
        }
        // The one in front lies over the others while they are on their way.
        if open < 1.0 && !cards.is_empty() {
            cards.rotate_left(1);
        }
        // Of the others an edge each, the last one first.
        let edges = (1..ids.len()).rev().filter(|_| can_pile && open < 1.0).map(|nth| {
            let side = px(nth as f32 * PEEK_IN);
            let edge = sheet(t).absolute().left(side).right(side).w_auto().top_0();
            let edge = edge.debug_selector(move || format!("message-edge-{nth}")).occlude();
            // A step nearer to the text's colour each: seen in a dark theme as in a light one.
            let ground = t.bg_elev.mix(t.text, 1.0 - 0.08 * nth as f32);
            edge.h(px(one + nth as f32 * PEEK)).bg(hsla(ground)).shadow(vec![]).opacity(1.0 - open)
        });
        let edges: Vec<_> = edges.collect();
        let hidden = if open == 0.0 { edges_of(&ids[1..]) } else { Vec::new() };
        // Nothing lies over an agent's notice while its time runs.
        laid.take(whole, &hidden, now, if counts { 0 } else { motion::ms(cx, OUT_MS) });
        if piled {
            let all = edges_of(&ids[1..]);
            laid.behind.extend(all);
        }
        let out = |covered: bool| {
            let those = laid.leaving.iter().filter(move |l| l.covered == covered);
            those.map(|l| leaving(l, l.was.top - top, t, cx)).collect::<Vec<_>>()
        };
        let (covered, gone) = (out(true), out(false));
        // Opening, the whole of it at once: a pointer on its way to the last one has not left them.
        let tall = if piled { mix(pile_high, high) } else { high };
        let moves = laid.spread.moving(now) || !laid.leaving.is_empty();
        drop(laid);

        let (at, beside) = (self.messages.at.clone(), self.panes_area());
        let panes = self.panes_area_cell();
        // Where they lie, for the agents' questions under them (`message_gone`), the browser pages
        // they cover (`cards_over`), and whether the pointer is over them: they spread out under it
        // and close up once it left them. A cursor that came to lie under a notice asks for the next
        // frame, which moves it.
        let ws = cx.weak_entity();
        let opens = piled && !pointed;
        let closes = waits || (can_pile && !piled);
        let probe = gpui::canvas(
            move |area, _, _| area,
            move |_, area, window, cx| {
                let typed = ws.upgrade().is_some_and(|ws| {
                    let rows = ws.read(cx).typing_rows(window, cx);
                    makes_way && rows.iter().any(|row| row.intersects(&area))
                });
                if at.replace(area) != area || panes.get() != beside || typed || moves {
                    window.on_next_frame(|window, _| window.refresh());
                }
                if opens || closes {
                    window.on_mouse_event(move |e: &MouseMoveEvent, _, window, _| {
                        let over = column(area).contains(&e.position);
                        if (over && opens) || (!over && closes) {
                            window.refresh();
                        }
                    });
                }
            },
        );
        // It takes no mouse of its own: beside the cards the panes keep their clicks.
        let column = messages_box(px(left), top, wide)
            .h(px(tall))
            .child(probe.absolute().top_0().left_0().size_full())
            .children(edges)
            .children(covered)
            .children(cards)
            .children(gone);
        Some(self.over_what_is_open(column, cx))
    }

    /// The title bar's room for a message: its free stretch left of the bell, but for what the
    /// window is moved by; `None` when that is too little to read.
    fn line_room(&self) -> Option<Bounds<Pixels>> {
        let (free, bell) = (self.cat_room().get(), self.messages.bell_at.get());
        let right = bell.left() - px(BAR_GAP);
        let wide = right - free.left() - px(trunkr_core::header_fit::SPACE_MIN);
        let wide = wide.min(px(BAR_MOST));
        (!free.is_empty() && wide >= px(BAR_LEAST)).then(|| {
            let at = gpui::point(right - wide, bell.top());
            Bounds::new(at, gpui::size(wide, bell.size.height))
        })
    }

    /// One message as a line in the title bar, over the dim of Settings and of a dialog: it hides
    /// nothing and is never hidden. The others are in the bell.
    fn message_in_line(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // It leaves the column for the bar: it is not gone.
        *self.messages.laid.borrow_mut() = Laid::default();
        // The bar's first frame is not drawn yet: nothing is lost for that.
        if self.messages.bell_at.get().is_empty() {
            window.on_next_frame(|window, _| window.refresh());
            return None;
        }
        let room = self.line_room();
        let place = if room.is_some() { Room::Line } else { Room::None };
        self.messages.stack.set_room(place, mono_ms());
        let (room, card) = room.zip(self.messages.stack.visible().into_iter().next())?;
        let was = self.messages.lined.replace(Some((card.id, card.at)));
        if was.is_some_and(|(was, _)| was != card.id) && !self.notice_counts() {
            self.messages.came.set(Some((card.id, cx.background_executor().now())));
        }
        let line = self.message_line(card, t, cx);
        let (at, line_at) = (self.messages.at.clone(), self.messages.line_at.clone());
        let probe =
            gpui::canvas(move |area, _, _| (at.set(area), line_at.set(area)), |_, _, _, _| {});
        let line = div()
            .absolute()
            .left(room.left())
            .top(room.top())
            .w(room.size.width)
            .h(room.size.height)
            .flex()
            .justify_end()
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_size(px(tokens::UI_FONT_SM))
            .child(line.relative().child(probe.absolute().top_0().left_0().size_full()));
        Some(gpui::deferred(line).with_priority(trunkr_ui::OVER_DIALOGS).into_any_element())
    }

    /// Message `card` in one line, in the bell's own voice.
    fn message_line(
        &self,
        card: &Card<Run>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = &crate::theme::over_fill(t, crate::theme::style(cx).title_bar.is_some());
        let t = &if self.open.settings.is_some() || self.overlay.read(cx).dialog_count() > 0 {
            dimmed(t)
        } else {
            *t
        };
        let id = card.id;
        let (icon, colour) = sign_of(card.kind, card.sign, t);
        let sign = icons::icon(icon, 14.0).text_color(hsla(colour.visible_on(t.ground)));
        let join = |parts: [&str; 2], by: &str| {
            parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(by)
        };
        // "Waits for your answer · Shop, Cart": what happens, then where, so a bar without the
        // room for all of it cuts the place. A title that says what happened is followed by why, not
        // by where: a click leads there.
        let (title, home, line) = self.words_of(card, cx);
        let home = home.unwrap_or_default();
        let (line, place) = if (card.by_pane || title.is_empty()) && !line.is_empty() {
            (line, join([&home, &title], ", "))
        } else {
            (join([&title, if line.is_empty() { &home } else { &line }], ": "), String::new())
        };
        let said = join([&line, &place], " \u{b7} ");
        let cut = |words: String| {
            let words = div().child(words).min_w(px(0.0));
            words.overflow_hidden().whitespace_nowrap().text_ellipsis()
        };
        let place = (!place.is_empty()).then(|| format!(" \u{b7} {place}"));
        let place = place.map(|place| cut(place).text_color(hsla(t.text_dim)));
        let line = self.read_whole(card, &line, 1.0, cut(line.clone())).flex_none().max_w_full();
        let words = div().flex().min_w(px(0.0)).overflow_hidden().child(line).children(place);
        let words = match &card.why {
            Some(why) => Tip::new("message-line-tip", format!("{said}\n{why}"), words),
            None => Tip::new("message-line-tip", said, words).when_cut(),
        };
        let goes = card.target != Target::None;
        div()
            .id(("message", id))
            .debug_selector(|| "message-line".into())
            .occlude()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h_full()
            .min_w(px(0.0))
            .pl(px(10.0))
            .pr(px(5.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_color(hsla(t.text))
            .when(goes, |d| d.cursor_pointer().hover(|s| s.bg(hsla(t.hover))))
            // A press never moves the keyboard here: its button goes with the message.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_hover(cx.listener(move |ws, on: &bool, _, cx| ws.hover_message(id, *on, cx)))
            .on_click(cx.listener(move |ws, _: &ClickEvent, window, cx| {
                ws.click_message(id, window, cx);
            }))
            .child(div().flex_none().child(sign))
            .child(words.min_w(px(0.0)))
            .children(self.message_button(card, None, cx))
            .child(self.message_close(card, 0, CLOSE_IN_LINE, t, cx))
            .children(card.key.as_deref().and_then(|key| self.question_place(key)))
    }

    /// The button of message `card`, or the quieter one `or` of those beside it.
    fn message_button(
        &self,
        card: &Card<Run>,
        or: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let (id, notice) = (card.id, card.key.clone());
        let button = or.map_or(card.action.as_ref(), |or| card.or.get(or));
        let (label, run) = button?;
        let run = run.clone();
        let press = cx.listener(move |ws, _: &Pressed, window, cx| {
            // Not a click on the message too.
            cx.stop_propagation();
            if notice.as_deref().is_some_and(|key| ws.notice_waits(key, window)) {
                return;
            }
            if ws.press_message(id, window, cx).is_some() {
                run(ws, window, cx);
            }
        });
        let key = match or {
            None => "message-action",
            Some(0) => "message-or",
            Some(_) => "message-or-too",
        };
        let button = Button::new((key, id), label.clone()).size(Size::Compact).on_press(press);
        Some(match or {
            Some(_) => button.variant(ButtonVariant::Ghost),
            // What the app itself asks for is its main thing to do.
            None if card.target == Target::Update => button.variant(ButtonVariant::Primary),
            None => button,
        })
    }

    /// The × of message `card`.
    fn message_close(
        &self,
        card: &Card<Run>,
        index: usize,
        side: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (id, key) = (card.id, card.key.clone());
        div()
            .id(("message-close", id))
            .debug_selector(move || format!("message-close-{index}"))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded(trunkr_ui::rpx(tokens::MENU_ITEM_RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
            .on_click(cx.listener(move |ws, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                ws.close_message(id, key.as_deref(), window, cx);
            }))
            .child(icons::icon(icons::CLOSE, 14.0).text_color(hsla(t.text_dim)))
    }

    /// A press on message `id`, on its button or its ×, takes it away and returns it. In the title
    /// bar and in a pile that has no room to spread out the next one comes up in its place, its button
    /// under the pointer: a second click right after is not for that one. The column leaves the room of
    /// one that went empty ([`Column`]). A message that only just came up there takes no click either
    /// ([`MEANT`]).
    fn press_message(
        &mut self,
        id: u64,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Card<Run>> {
        if !self.press_is_meant(id, window, cx) {
            return None;
        }
        let clicked = !window.last_input_was_keyboard();
        if clicked && (!self.messages.line_at.get().is_empty() || self.messages.stack.piled()) {
            trunkr_ui::rest_pointer(window, cx);
        }
        self.take_message(id, cx)
    }

    /// Whether a press on message `id` was for that one, not for what was there before it.
    fn press_is_meant(&self, id: u64, window: &Window, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let came = self.messages.came.get().filter(|(came, _)| *came == id);
        let is_new = came.is_some_and(|(_, at)| now.duration_since(at) < MEANT);
        let rests = self.message_under_rest(window, cx) && trunkr_ui::press_rests(window, cx);
        window.last_input_was_keyboard() || !is_new && !rests
    }

    /// Whether the pointer still rests where it pressed another message or a ×, on what came up
    /// there since: nobody pointed at that.
    pub(super) fn message_under_rest(&self, window: &Window, cx: &App) -> bool {
        let under = self.messages.at.get().contains(&window.mouse_position());
        under && trunkr_ui::pointer_rests(window, cx)
    }

    /// Message `id` was clicked: it goes, and the user to where it points. One that asks for their word
    /// stays until it has that.
    fn click_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let asks = self.messages.stack.cards().iter().find(|card| card.id == id && card.asks);
        if let Some(target) = asks.map(|card| card.target.clone()) {
            if self.press_is_meant(id, window, cx) {
                self.go_to(&target, window, cx);
            }
            return;
        }
        if let Some(card) = self.press_message(id, window, cx) {
            self.go_to(&card.target, window, cx);
        }
    }

    /// Message `id` was closed, and with it the question it stood for as `key`.
    fn close_message(
        &mut self,
        id: u64,
        key: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if key.is_some_and(|key| self.notice_waits(key, window)) {
            return;
        }
        if self.press_message(id, window, cx).is_some()
            && let Some(key) = key
        {
            self.close_question(key, window, cx);
            self.names_put_away(key, cx);
            self.offer_put_away(key, cx);
            self.update_put_away(key, cx);
        }
    }

    /// What message `card` says: its title, where the pane it is about is, and its line. A
    /// question's line is what it asks now, and it has no title.
    fn words_of(&self, card: &Card<Run>, cx: &App) -> (SharedString, Option<String>, String) {
        if let Some((asks, place)) = card.key.as_deref().and_then(|key| self.question_line(key, cx))
        {
            return (SharedString::default(), Some(place), asks);
        }
        let title = self.title_now(&card.target, card.by_pane, &card.title, cx);
        let home = pane_of(&card.target).and_then(|id| self.home_of_pane(id, cx));
        let home = home.filter(|home| !title.is_empty() && *home != *title);
        (title, home, card.line.clone())
    }

    /// `words`, which begin with what happens, `line`, in `rows` rows at most. A notice's time runs
    /// while all of that can be read ([`Self::question_read`]).
    fn read_whole(&self, card: &Card<Run>, line: &str, rows: f32, words: impl IntoElement) -> Div {
        let read = card.key.as_deref().and_then(|key| self.question_read(key));
        let line = line.to_owned();
        let probe = read.map(|read| {
            let probe = gpui::canvas(
                move |area, window, _| {
                    // Rows break at a word: the last part of one is no room.
                    let room = area.size.width * if rows > 1.0 { rows * 0.85 } else { 1.0 };
                    let room = Bounds::new(area.origin, gpui::size(room, area.size.height));
                    read.on_screen.set(!trunkr_ui::overflows(&line, room, window));
                },
                |_, _, _, _| {},
            );
            probe.absolute().top_0().left_0().size_full()
        });
        div().relative().min_w(px(0.0)).child(words).children(probe)
    }

    /// Message `card` whole, and its title and line as it says them. `more` others lie behind it.
    fn message_card(
        &self,
        index: usize,
        card: &Card<Run>,
        (way, more): (Way, usize),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, (SharedString, String, bool)) {
        let id = card.id;
        let goes = card.target != Target::None;
        let pointed = hsla(t.active_frame());
        let (title, home, line) = self.words_of(card, cx);
        let untitled = title.is_empty();
        // What happens, then where, as in the title bar.
        let said = [&*line, home.as_deref().unwrap_or_default()];
        let said = said.into_iter().filter(|part| !part.is_empty());
        let said = said.collect::<Vec<_>>().join(" \u{b7} ");
        let (own_title, own_said) = (title.clone(), said.clone());
        let title = cut_text(("message-title", id), title)
            .h(px(18.0))
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text));
        // How many lie behind it, beside its title.
        let behind = (more > 0).then(|| {
            let chip = div().debug_selector(|| "message-more".into()).flex_none().px(px(7.0));
            let chip = chip.rounded(trunkr_ui::rpx(9.0)).bg(hsla(t.hover_on(t.bg_elev)));
            chip.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim))
        });
        let behind = behind.map(|chip| chip.child(format!("+{more}")));
        let close = self.message_close(card, index, CLOSE, t, cx);
        let line_words = div().line_clamp(3).text_ellipsis().child(said.clone());
        let line = self.read_whole(card, &line, 2.0, line_words);
        let wide = card.action.as_ref().is_some_and(|(l, _)| l.chars().count() >= WIDE_BUTTON);
        let is_beside = card.action.is_some() && card.or.is_empty() && !wide;
        let fits = if is_beside { LINE_FITS_BESIDE } else { LINE_FITS };
        let long = said.chars().count() > fits;
        let tips: Vec<&str> =
            long.then_some(&*said).into_iter().chain(card.why.as_deref()).collect();
        let line = if !tips.is_empty() {
            let tip = Tip::new(("message-line", id), tips.join("\n"), line);
            // Under the line it would lie on the buttons there.
            let tip = if card.or.is_empty() { tip } else { tip.beside(&self.messages.at) };
            tip.min_w(px(0.0)).into_any_element()
        } else {
            line.into_any_element()
        };
        let action = self.message_button(card, None, cx);
        let or = (0..card.or.len()).filter_map(|or| self.message_button(card, Some(or), cx));
        let or: Vec<Button> = or.collect();
        // One short button stands beside the words, always in the same place. Several stand under
        // them, the first one first, and so does a wide one; where the message is narrow, in rows.
        let (beside, under) = if or.is_empty() && !wide {
            (action, None)
        } else {
            // As far as below the ×, which stands at the top.
            let row = div().flex().flex_wrap().items_center().mr(px(-CLOSE - 12.0));
            (None, Some(row.gap(px(8.0)).pt(px(9.0)).children(action).children(or)))
        };
        let tall = under.is_some();
        let column = self.messages.column.clone();
        let high = gpui::canvas(
            move |area, window, _| {
                // What stands under it goes by that.
                if column.borrow_mut().drawn(id, area.size.height.into()) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        let (named, unnamed) = if untitled { (None, behind) } else { (behind, None) };
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .justify_center()
            .min_w(px(0.0))
            .min_h(px(TILE))
            .when(!untitled, |d| {
                let head = div().debug_selector(move || format!("message-head-{index}"));
                let head = head.flex().items_center().gap(px(8.0)).min_w(px(0.0));
                d.child(head.child(title).children(named))
            })
            .when(!said.is_empty(), |d| {
                let colour = if untitled { t.text } else { t.text_dim };
                d.child(div().text_color(hsla(colour)).child(line))
            })
            .children(under);
        let inside = beside_tile(tile(card.kind, card.sign, t))
            .child(text)
            .children(unnamed)
            .children(beside.map(|button| div().flex_none().child(button)))
            // In the corner where the words are more than a line or two.
            .child(close.ml(px(-8.0)).when(tall, |d| d.self_start().mt(px(-5.0))));
        let up = motion::animation(cx, SPREAD_MS, Curve::EASE_OUT);
        let key = |name: &str| SharedString::from(format!("message-{name}-{id}-{}", card.at));
        let inside = match way {
            Way::Up => {
                inside.with_animation(key("up"), up, |el, d| el.opacity(d)).into_any_element()
            }
            _ => inside.into_any_element(),
        };
        let el = sheet(t)
            .id(("message", id))
            .debug_selector(move || format!("message-{index}"))
            .occlude()
            .when(goes, |d| d.cursor_pointer().hover(move |s| s.border_color(pointed)))
            // A press never moves the keyboard here: its button goes with the message.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_hover(cx.listener(move |ws, on: &bool, _, cx| ws.hover_message(id, *on, cx)))
            .on_click(cx.listener(move |ws, _: &ClickEvent, window, cx| {
                ws.click_message(id, window, cx);
            }))
            // Its border is outside of what a child fills.
            .child(high.absolute().top(px(-1.0)).bottom(px(-1.0)).left_0().w(px(1.0)))
            .child(inside)
            .children(card.key.as_deref().and_then(|key| self.question_place(key)));
        // Each message comes in once; a new one about the same pane comes in anew.
        let el = match way {
            Way::In => {
                let comes = motion::animation(cx, IN_MS, SLIDE_IN);
                let comes_in =
                    |el: gpui::Stateful<Div>, d: f32| el.opacity(d).left(px(IN_FROM * (1.0 - d)));
                el.with_animation(key("in"), comes, comes_in).into_any_element()
            }
            _ => el.into_any_element(),
        };
        (el, (own_title, own_said, tall))
    }

    /// How far from the window's right edge what lies over the window at the top right stands: beside
    /// the side panel, whose controls no card covers, while the panes left of it have the room.
    pub(super) fn cards_right(&self, window: &Window) -> f32 {
        let panes = self.panes_area();
        let beside = f32::from(window.viewport_size().width - panes.right());
        let room = f32::from(panes.size.width) >= LEAST + 2.0 * EDGE;
        // The gutter alone is no panel, and a page or Settings has the whole width.
        let over = self.page.is_some() || self.open.settings.is_some();
        if !over && room && beside > 2.0 * EDGE { beside + EDGE } else { RIGHT }
    }

    /// The same for the agents' questions, whose stack keeps the edge's room itself.
    pub(super) fn asks_right(&self, window: &Window) -> f32 {
        self.cards_right(window) - EDGE
    }

    /// The left edge of the messages' column and its width: at the top right of the panes, narrower
    /// where they are.
    fn messages_column(&self, window: &Window) -> (f32, f32) {
        let (width, right) = (f32::from(window.viewport_size().width), self.cards_right(window));
        let wide = match right > RIGHT {
            true => WIDTH.min(f32::from(self.panes_area().size.width) - 2.0 * EDGE),
            false => WIDTH,
        };
        (width - right - wide, wide)
    }

    /// Where the column at the top right begins that holds the agents' questions and the messages,
    /// between `left` and `right`: under the tab strip and a pane's header, at the same height on
    /// every tab, so none of their buttons is under it. Lower only where the head of what is there
    /// ends lower: a web page's address, a find bar, a document over the panes.
    pub(super) fn column_top(&self, left: f32, right: f32, window: &Window, cx: &App) -> f32 {
        let header = crate::theme::frame(cx).header_h;
        let card = TITLE_BAR_HEIGHT + super::tab_strip::HEIGHT + f32::from(trunkr_ui::line());
        let under = card + header;
        if self.page.is_some() || self.open.settings.is_some() {
            return under + GAP;
        }
        let there = |b: &Bounds<Pixels>| {
            !b.is_empty() && f32::from(b.left()) < right && f32::from(b.right()) > left
        };
        let heads = self.heads_at(window, cx);
        let ends = heads.iter().filter(|b| there(b)).map(|b| f32::from(b.bottom()));
        ends.fold(under, f32::max) + GAP
    }

    /// The heads at the top of the panes that have buttons: of the shown tab's upper panes, with
    /// a web page's address or an open find bar, or of the document over them.
    fn heads_at(&self, window: &Window, cx: &App) -> Vec<Bounds<Pixels>> {
        let head = |b: Bounds<Pixels>, high: f32| {
            Bounds::new(b.origin, gpui::size(b.size.width, px(high)))
        };
        if let Some(doc) = self.doc_over() {
            let find = find_bar::drawn_at(find_bar::Over::Document, window, cx);
            return find.into_iter().chain([head(doc, DOC_HEAD)]).collect();
        }
        // A maximized pane hides the others' headers.
        let panes = match self.maximized_in_tab() {
            Some(one) => vec![one],
            None => layout::panes(self.tabs.active()),
        };
        let top = self.panes_area().top();
        let high = crate::theme::frame(cx).header_h;
        let upper = panes.iter().filter_map(|id| {
            let card = self.drags.pane_bounds.get(id)?.bounds.get();
            (!card.is_empty() && card.top() < top + px(high)).then_some((id, card))
        });
        let mut heads: Vec<Bounds<Pixels>> = Vec::new();
        for (id, card) in upper {
            let page = self.page_head(*id, cx);
            heads.push(head(card, high + page.unwrap_or(0.0)));
            heads.extend(self.find_in(card, window, cx));
        }
        heads
    }

    /// The find bar of the terminal whose pane lies at `card`, as last drawn, while it is open.
    pub(super) fn find_in(
        &self,
        card: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<Bounds<Pixels>> {
        let found = find_bar::drawn_at(find_bar::Over::Terminal, window, cx);
        found.into_iter().find(|bar| card.contains(&bar.center()))
    }

    /// How far down the messages stand, `high` px of them: where their column begins
    /// ([`Self::column_top`]), under the agents' questions and the update card. While the pointer is
    /// over them they stay where they are; whether they stand elsewhere once it left. `None` where
    /// those leave them no place: one would hide the other.
    fn messages_top(
        &self,
        left: f32,
        wide: f32,
        high: f32,
        pointed: bool,
        window: &Window,
        cx: &App,
    ) -> Option<(f32, bool)> {
        let asks = self.asks_at_panes().chain(self.asks_stack_at());
        // Nor on a dialog, whose question is read and answered under them.
        let there = asks.chain(self.update_notice_at(cx));
        let there = there.chain(self.overlay.read(cx).top_dialog_card()).filter(|b| {
            !b.is_empty() && f32::from(b.left()) < left + wide && f32::from(b.right()) > left
        });
        let taken: Vec<(f32, f32)> =
            there.map(|b| (f32::from(b.top()), f32::from(b.bottom()))).collect();
        let from = self.column_top(left, left + wide, window, cx);
        let floor = f32::from(window.viewport_size().height) - EDGE;
        // With nothing there the window alone is too low: they begin where they always do.
        let begins = || clear(from, high, &taken).then_some(from);
        let wants = free_top(from, high, floor, &taken).or_else(begins);
        let stays = self.messages.top.get().filter(|&top| pointed && clear(top, high, &taken));
        let top = stays.or(wants)?;
        Some((top, wants != Some(top) || self.messages.column.borrow().holds_room()))
    }

    /// The panes whose agent needs the user, the one that has waited longest first.
    pub(super) fn needing(&self, now: u64, cx: &App) -> Vec<PaneId> {
        let needs = |id: &PaneId| self.state_shown(*id, cx) == Some(AgentState::NeedsYou);
        let mut panes: Vec<PaneId> = self.panes.keys().copied().filter(needs).collect();
        panes.sort_by_key(|&id| (Reverse(self.held_ms(id, now)), id));
        panes
    }

    /// The taskbar shows how many those are, and its button flashes once as the first one comes while
    /// another app is in front, where the user wants to hear of it there.
    pub(super) fn tell_taskbar(&mut self, cx: &mut Context<Self>) {
        let count = self.needing(mono_ms(), cx).len();
        let colour = trunkr_ui::chrome(cx).state(AgentState::NeedsYou.color());
        if !self.taskbar.show(count, colour)
            || cx.active_window().is_some()
            || trunkr_pulse::notify_channel(&super::pulse::settings(cx).0, false, false).is_none()
        {
            return;
        }
        #[cfg(test)]
        {
            self.taskbar.flashes += 1;
        }
        let main = self.main_window;
        // The window may be busy with what brought this.
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, window, _| window.request_attention());
        });
    }

    /// Where the bell was drawn last.
    pub(super) fn bell_place(&self) -> Bounds<Pixels> {
        self.messages.bell_at.get()
    }

    /// The bell in the title bar: how many agents need the user, in their state's colour, or a dot
    /// for news they have not seen. It swings once when an agent comes to need the user. A click
    /// opens its list.
    pub(super) fn bell_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let at = self.messages.bell_at.clone();
        // What stands over Settings goes by its place in the last frame: once more when it moves.
        let probe = gpui::canvas(
            move |b, window, _| {
                if at.replace(b) != b {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        self.bell(t, Some(probe.absolute().top_0().left_0().size_full()), cx)
    }

    /// [`Self::bell_button`], with what measures its place.
    fn bell(
        &self,
        t: &ChromeTheme,
        probe: Option<gpui::Canvas<()>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "tool-bell";
        let now = mono_ms();
        let needing = self.needing(now, cx);
        let state = (!needing.is_empty()).then(|| t.state(AgentState::NeedsYou.color()));
        // The state's colour as the bar can show it: a light theme darkens it.
        let readable = state.map(|c| c.readable_on(t.ground));
        let glyph = icons::icon(icons::BELL, 16.0)
            .text_color(hsla(readable.unwrap_or(t.text_dim)))
            .group_hover(id, |s| s.text_color(hsla(readable.unwrap_or(t.text))));
        // A swing per pane that came to need the user, not again for the same one. With motion off
        // the animation is over at once, and its end is the bell at rest.
        let glyph = match state {
            Some(_) => glyph
                .with_animation(
                    ("bell-swing", self.bell_rings),
                    motion::animation(cx, BELL_MS, Curve::LINEAR),
                    |glyph, d| glyph.with_transformation(Transformation::rotate(radians(swing(d)))),
                )
                .into_any_element(),
            None => glyph.into_any_element(),
        };
        let new = self.messages.bell.unread();
        let badge = match state {
            Some(c) => {
                Some(super::titlebar::count_badge(id, needing.len(), c, t.bg.readable_on(c)))
            }
            None => (new > 0).then(|| {
                let dot = div().debug_selector(|| "tool-bell-new".into()).absolute();
                let dot = dot.top(px(3.0)).right(px(3.0)).size(px(7.0)).rounded_full();
                dot.bg(hsla(t.text)).border_1().border_color(hsla(t.ground))
            }),
        };
        let button = div()
            .id(id)
            .group(id)
            .debug_selector(move || id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .relative()
            // Its list hangs below the bar, right edges in line.
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Right))
            .children(probe)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .on_click(cx.listener(move |ws, event: &ClickEvent, window, cx| {
                let items = ws.bell_items(cx);
                open_dropdown(window, cx, MenuFamily::List, event.position(), items);
                ws.messages.list = ws.overlay.read(cx).open_menu_id();
            }))
            .child(glyph)
            .children(badge);
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        let mut tip = bell::tip(needing.len(), new);
        // Settings take the keys: the shortcut does nothing there.
        if self.open.settings.is_none() {
            let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
            tip = crate::resolved_bindings(config).labeled(&tip, KeyAction::Messages);
        }
        Tip::new("tool-bell-tip", tip, button).flex_none().into_any_element()
    }

    /// The bell's list by its shortcut, where a click on it opens it.
    pub(super) fn open_messages(
        &mut self,
        _: &super::OpenMessages,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bell = (self.messages.bell_at.get(), trunkr_ui::Align::Right);
        let items = self.bell_items(cx);
        trunkr_ui::open_dropdown_off(window, cx, MenuFamily::List, bell, items);
        self.messages.list = self.overlay.read(cx).open_menu_id();
    }

    /// The bell once more over Settings, whose dim lies on the title bar: its list is in reach from
    /// there too.
    pub(super) fn bell_over_settings(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.open.settings.as_ref()?;
        let at = self.messages.bell_at.get();
        // It covers the bell under the dim, and reads on that as the window's buttons do. Only that
        // one measures: this one would put its own old place over the new one.
        let over = div().absolute().left(at.left()).top(at.top());
        (!at.is_empty()).then(|| over.child(self.bell(&dimmed(t), None, cx)))
    }

    /// The bell's list: who needs the user now, longest wait first, then the news, which are read
    /// from here on. One who needs the user stands there alone, with what it needs now. Its rows are
    /// those of the click, so none moves under the pointer.
    fn bell_items(&mut self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let (now, t) = (mono_ms(), *trunkr_ui::chrome(cx));
        let this = cx.entity().downgrade();
        // Two lines, as Ctrl+K has them: what it is about, and under it where and what.
        let row = |kind, target: Target, icon, (title, line, place): Said, ms, read| {
            let (shape, colour) = mark_of(kind, &t);
            let (title, line) = if title.is_empty() { (line, title) } else { (title, line) };
            // A long name leaves room for what is said: the tooltip has it whole.
            let home = place.split(" \u{b7} ").next().filter(|home| *home != line);
            let home = home.map(|home| match home.char_indices().nth(HOME_FITS) {
                Some((at, _)) if !line.is_empty() => format!("{}\u{2026}", home[..at].trim_end()),
                _ => home.to_owned(),
            });
            let home = home.unwrap_or_default();
            let under = [&*home, &*line].into_iter().filter(|part| !part.is_empty());
            let under = under.filter(|part| *part != title).collect::<Vec<_>>().join(" \u{b7} ");
            let tip = [&*title, &*line, &*place].into_iter().filter(|part| !part.is_empty());
            let tip = tip.collect::<Vec<_>>().join("\n");
            let inert = target == Target::None;
            let this = this.clone();
            let item = MenuItem::item(title, move |window, cx| {
                let _ = this.update(cx, |ws, cx| ws.go_to(&target, window, cx));
            });
            let icon: PaneMark = icon;
            let item = item
                .lead(move |t| icon.draw_own(tokens::ICON, t.text_dim, t))
                .mark(shape, if read { t.text_faint } else { colour })
                .right(age(ms))
                .tip(tip);
            let item = if under.is_empty() { item } else { item.under(under) };
            if inert { item.inert() } else { item }
        };
        // The way to put one off, beside the way to it.
        let later = |item: MenuItem, id: PaneId| {
            let this = cx.entity().downgrade();
            item.or("Later", move |window, cx| {
                let _ = this.update(cx, |ws, cx| ws.open_later(id, window, cx));
            })
        };
        let mut items = Vec::new();
        let needing = self.needing(now, cx);
        if !needing.is_empty() {
            items.push(MenuItem::Caption(AgentState::NeedsYou.word().into()));
        }
        let news = self.messages.bell.news();
        let says_it_now = |target: &Target| pane_of(target).is_some_and(|id| needing.contains(&id));
        let news: Vec<_> = news.iter().filter(|e| !says_it_now(&e.target)).collect();
        for id in needing.iter().copied() {
            let kind = self.pulse_of(id, cx).and_then(|info| wait_kind_of(Some(&info)));
            let line = || kind.map_or(AgentState::NeedsYou.word(), |kind| kind.text()).to_owned();
            let asks = self.question_of(id).map(|(asks, _)| asks);
            let waits = || self.waits_words(id).map(|(line, _)| line.to_owned());
            let line = asks.or_else(waits).or_else(|| self.limit_line(id, cx)).unwrap_or_else(line);
            let said = (self.pane_label(id, cx).to_string(), line, self.place_label(id, cx));
            let target = Target::Pane(layout::leaf_id(id));
            let held = self.held_ms(id, now).unwrap_or(0);
            let item = row(Kind::NeedsYou, target, self.pane_mark(id, cx), said, held, false);
            items.push(if self.can_wait(id, cx) { later(item, id) } else { item });
        }
        let off = self.waiting_for_later();
        if !off.is_empty() {
            items.push(MenuItem::Caption("Later".into()));
            items.extend(off.into_iter().map(|(id, back)| self.later_row(id, back, cx)));
        }
        if !news.is_empty() {
            items.push(MenuItem::Caption("Earlier".into()));
            items.extend(news.iter().map(|e| {
                let title = self.title_now(&e.target, e.by_pane, &e.title, cx).to_string();
                let pane = pane_of(&e.target).filter(|&id| self.leaf(id).is_some());
                let place = pane.map_or_else(|| e.place.clone(), |id| self.place_label(id, cx));
                let said = (title, e.line.clone(), place);
                // What is about no pane that is still there has the app's own bell.
                let icon = pane.map_or(PaneMark::Icon(icons::BELL), |id| self.pane_mark(id, cx));
                let item =
                    row(e.kind, e.target.clone(), icon, said, now.saturating_sub(e.at), e.read);
                match pane.filter(|&id| self.can_wait(id, cx)) {
                    Some(id) => later(item, id),
                    None => item,
                }
            }));
            items.push(MenuItem::Separator);
            let this = this.clone();
            let clear = MenuItem::item("Clear", move |_, cx| {
                let _ = this.update(cx, |ws, cx| {
                    ws.messages.bell.clear();
                    cx.notify();
                });
            });
            items.push(clear.icon(icons::CLOSE));
        }
        if items.is_empty() {
            items.push(MenuItem::Note("Nothing new".into()));
        }
        self.messages.bell.read_all();
        // The list says what the messages said: that does not come back after it.
        if self.messages.stack.listed(now) {
            self.message_gone();
        }
        cx.notify();
        items
    }

    /// The titles and lines on screen, the newest last.
    #[cfg(test)]
    pub(crate) fn messages(&self) -> Vec<(String, String)> {
        let shown = self.messages.stack.visible().into_iter();
        shown.map(|c| (c.title.clone(), c.line.clone())).collect()
    }

    /// The key of the newest message on screen.
    #[cfg(test)]
    pub(super) fn last_message(&self) -> Option<u64> {
        self.messages.stack.visible().last().map(|card| card.id)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::pulse::tests::{
        activate, activate_window, ask_approval, click_on, draw, set_info, set_status, setup,
    };
    use super::*;
    use crate::workspace::settings::{OpenSettings, SettingsEvent};
    use gpui::{Entity, Point, TestAppContext, VisualTestContext, point};
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::{PulseInfo, Status};
    use trunkr_ui::motion::{Mode, Motion, Speed};

    /// Panes 1 to `panes` side by side in the window the user is in, pane 1 active, the agents'
    /// status on. Nothing moves, so a message is drawn where it stays.
    fn window(cx: &mut TestAppContext, panes: u64) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = setup(cx, panes);
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        status(true, cx);
        activate_window(cx);
        (view, cx)
    }

    /// The agents' status as `on`, their messages on.
    fn status(on: bool, cx: &mut VisualTestContext) {
        let pulse = serde_json::json!({"enabled": on, "inAppNotifications": true});
        cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings(pulse)));
    }

    /// Pane `id` in a tab of its own, behind the one on screen.
    fn behind(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let front = ws.tabs.active_index();
                let palette = trunkr_core::theme_file::Palette::builtin(Default::default());
                let none = || "none".to_owned();
                let shell = crate::pane::Shell::start_pane(Err(none()), Some(none()), palette);
                ws.tabs.open_tab(id, &PaneLaunch::default());
                ws.new_pane(id, shell.unwrap(), PaneLaunch::default(), window, cx);
                ws.tabs.select(front);
                cx.notify();
            })
        });
        super::super::ssh_exit::wait_until_ended(view, cx);
    }

    fn tell(view: &Entity<Workspace>, m: Message, cx: &mut VisualTestContext) {
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.say(m, cx)));
        draw(cx);
        draw(cx);
    }

    /// The lines on screen, newest last.
    fn lines(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        draw(cx);
        cx.update(|_, cx| view.read(cx).messages().into_iter().map(|(_, line)| line).collect())
    }

    fn unread(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).messages.bell.unread())
    }

    fn at(selector: &'static str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        draw(cx);
        cx.debug_bounds(selector)
    }

    /// The pointer goes to `to`, and what that changes is drawn.
    fn point_at(to: Point<Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(to, None, gpui::Modifiers::none());
        draw(cx);
        draw(cx);
    }

    /// Far from every message.
    fn point_away(cx: &mut VisualTestContext) {
        point_at(point(px(5.0), px(5.0)), cx);
    }

    /// What came up was there long enough to be meant ([`MEANT`]), and nothing is on its way any more:
    /// a motion runs on real time, which the test's clock does not move.
    pub(in crate::workspace) fn a_moment(cx: &mut VisualTestContext) {
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        draw(cx);
        cx.executor().advance_clock(MEANT);
    }

    fn menu_open(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).menu_open())
    }

    #[gpui::test]
    fn a_question_in_another_tab_is_told_and_a_click_goes_there(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        behind(&view, 2, cx);
        ask_approval(&view, 2, cx);
        assert_eq!(lines(&view, cx), ["Wants your approval"]);
        assert!(at("tool-bell-count", cx).is_some(), "the bell counts no agent");
        click_on("message-0", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((ws.active, ws.tabs.active_index()), (2, 1), "it leads elsewhere");
        });
        assert!(lines(&view, cx).is_empty(), "it stayed");
        // The bell counts the agent until it is answered.
        assert!(at("tool-bell-count", cx).is_some());
        set_status(&view, 2, Status::Working, cx);
        assert!(at("tool-bell-count", cx).is_none(), "it counts on");
    }

    /// WHEN the user types in a pane and presses a message's button, a row or an empty place beside
    /// the panes, or saves a name by a press there THEN the pane still has the keyboard. WHEN what
    /// had it is gone, or it came to the window itself, THEN the pane has it again, or the page that
    /// shows.
    #[gpui::test]
    fn typing_goes_on_in_the_pane_after_a_press_beside_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        cx.simulate_resize(gpui::size(px(1400.0), px(900.0)));
        activate(&view, 1, cx);
        let typed = |cx: &mut VisualTestContext| {
            draw(cx);
            let keys = |ws: &Workspace, id: PaneId, window: &Window, cx: &App| {
                ws.panes[&id].view.read(cx).focus_handle().is_focused(window)
            };
            cx.update(|window, cx| [1, 2].map(|id| keys(view.read(cx), id, window, cx)))
        };
        assert_eq!(typed(cx), [true, false]);
        tell(&view, Message::news("a.rs", "Discarded").action("Undo", |_, _, _| {}), cx);
        let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[0].id);
        click_on(format!("button:message-action-{id}").leak(), cx);
        assert!(lines(&view, cx).is_empty(), "the button did nothing");
        assert_eq!(typed(cx), [true, false], "after a message's button");
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.visible = true;
                ws.side.show(crate::workspace::side_panel::SideTab::Files);
                cx.notify();
            })
        });
        for area in ["area-left", "area-right"] {
            let at = at(area, cx).unwrap_or_else(|| panic!("{area} is not drawn"));
            for spot in [at.center(), point(at.center().x, at.bottom() - px(8.0))] {
                cx.simulate_click(spot, gpui::Modifiers::none());
                assert_eq!(typed(cx), [true, false], "after a press in {area}");
            }
        }
        // A name being typed is saved by such a press, and its pane has the keyboard.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename(2, window, cx)));
        draw(cx);
        cx.simulate_input("cart");
        let empty = at("area-left", cx).unwrap();
        cx.simulate_click(
            point(empty.center().x, empty.bottom() - px(8.0)),
            gpui::Modifiers::none(),
        );
        assert_eq!(typed(cx), [false, true], "after a name");
        cx.update(|_, cx| assert_eq!(view.read(cx).pane_label(2, cx), "cart"));
        // What had the keyboard goes, and the window itself gets it (a dialog's opener is gone).
        let gone = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.focus(&cx.focus_handle(), cx));
        };
        let itself = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let root = view.read(cx).focus.clone();
                window.focus(&root, cx);
            });
        };
        gone(cx);
        assert_eq!(typed(cx), [false, true], "after a control that went");
        itself(cx);
        assert_eq!(typed(cx), [false, true], "from the window itself");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        for lose in [&gone as &dyn Fn(&mut VisualTestContext), &itself] {
            draw(cx);
            lose(cx);
            draw(cx);
            cx.update(|window, cx| {
                let ws = view.read(cx);
                assert!(ws.on_home(), "the page went");
                assert!(ws.page_focus(cx).unwrap().is_focused(window), "the page has no keyboard");
            });
        }
    }

    #[gpui::test]
    fn what_the_user_sees_happen_is_no_message_and_read(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        set_status(&view, 1, Status::Done, cx);
        assert!(lines(&view, cx).is_empty(), "about the pane looked at");
        let news = cx.update(|_, cx| view.read(cx).messages.bell.news().len());
        assert_eq!((news, unread(&view, cx)), (1, 0), "the bell keeps it, read");
        let (status, dur) = (Status::Done, Some("6m4s".to_owned()));
        set_info(&view, 2, PulseInfo { status, dur, ..PulseInfo::default() }, cx);
        assert_eq!(lines(&view, cx), ["Done in 6 min"]);
        assert_eq!(unread(&view, cx), 1);
        // A look at the pane ends both.
        activate(&view, 2, cx);
        assert!(lines(&view, cx).is_empty(), "looked at, and still told");
        assert_eq!(unread(&view, cx), 0);
    }

    /// A pane whose session ended says so itself once it is on screen, beside the one the user is
    /// in too: the message about it goes.
    #[gpui::test]
    fn what_an_ended_pane_on_screen_says_is_no_message_too(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        behind(&view, 3, cx);
        for id in [2, 3] {
            let title = format!("Server {id} disconnected");
            tell(&view, Message::failed(title, "").pane(id), cx);
        }
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.show_home(window, cx);
                ws.activate(1, window, cx);
            })
        });
        assert_eq!(lines(&view, cx).len(), 1, "of the one in another tab");
        assert_eq!(unread(&view, cx), 1);
    }

    /// A pane another agent started tells the user what it needs from them; what it finished is
    /// that agent's to know, until the user takes the pane over or that agent is gone.
    #[gpui::test]
    fn what_a_helper_finishes_is_its_agents_business(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        let started = |kept: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, _| {
                    let started = ws.started.entry(2).or_default();
                    (started.by, started.kept) = (1, kept);
                    ws.panes.get_mut(&2).unwrap().pulse.forget_told();
                })
            });
            set_status(&view, 2, Status::Working, cx);
        };
        set_status(&view, 1, Status::Working, cx);
        started(false, cx);
        set_status(&view, 2, Status::Done, cx);
        assert!(lines(&view, cx).is_empty() && unread(&view, cx) == 0, "a helper's Done is told");
        ask_approval(&view, 2, cx);
        assert_eq!(lines(&view, cx), ["Wants your approval"], "its question is not");
        started(true, cx);
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(lines(&view, cx), ["Done"], "the user's own pane now");
        // The agent that started it is gone: nobody else hears of it.
        started(false, cx);
        set_status(&view, 1, Status::Exited, cx);
        let (status, dur) = (Status::Done, Some("5s".to_owned()));
        set_info(&view, 2, PulseInfo { status, dur, ..PulseInfo::default() }, cx);
        assert_eq!(lines(&view, cx), ["Done in 5 s"]);
    }

    /// With the status off, a line that says one is forged: no message, no news, no swing.
    #[gpui::test]
    fn nothing_is_told_while_the_status_is_off(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        status(false, cx);
        ask_approval(&view, 2, cx);
        set_status(&view, 2, Status::Done, cx);
        assert!(lines(&view, cx).is_empty() && unread(&view, cx) == 0);
        assert_eq!(cx.update(|_, cx| view.read(cx).bell_rings), 0);
    }

    /// While the window is in the background a system notification says it, in the app's own words
    /// only: nothing the agent wrote goes there.
    #[gpui::test]
    fn a_system_notification_says_nothing_an_agent_wrote(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            cx.set_app_identity(crate::APP_ID, "Trunkr");
            let on = serde_json::json!({"enabled": true, "notifications": true});
            cx.set_global(crate::pulse::PulseSettings(on));
        });
        let (status, needs_approval) = (Status::Waiting, true);
        let (label, detail) = ("the label".into(), Some("the detail".into()));
        let info = PulseInfo { status, needs_approval, label, detail, ..Default::default() };
        set_info(&view, 1, info, cx);
        let shown = cx.shown_system_notifications();
        let body: Vec<_> = shown.iter().map(|n| n.body.to_string()).collect();
        assert_eq!(body, ["Wants your approval"]);
        assert!(!shown[0].title.contains("the "), "{}", shown[0].title);
        assert!(lines(&view, cx).is_empty(), "said twice");
    }

    /// The bell counts the agents that need the user and has a dot for news; its list hangs under it:
    /// those agents first, then the news, which are read from then on. A click on a row goes there.
    #[gpui::test]
    fn the_bell_lists_who_needs_the_user_then_the_news(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 3);
        let bell = at("tool-bell", cx).expect("the bell is drawn");
        assert!(at("tool-bell-count", cx).is_none(), "a count of nothing");
        set_status(&view, 3, Status::Done, cx);
        assert!(at("tool-bell-new", cx).is_some(), "no word of the news");
        assert!(at("tool-bell-count", cx).is_none(), "news count as agents that wait");
        ask_approval(&view, 2, cx);
        assert_eq!(unread(&view, cx), 1);
        assert!(at("tool-bell-count", cx).is_some() && at("tool-bell-new", cx).is_none());
        click_on("tool-bell", cx);
        assert!(menu_open(&view, cx), "no list");
        // Row 0 is "Needs you", row 1 the waiting pane, row 2 "Earlier", row 3 the finished one.
        let row = at("menu-row-1", cx).expect("the waiting pane's row");
        assert!(row.top() > bell.bottom(), "not under the bell: {row:?} {bell:?}");
        assert_eq!(unread(&view, cx), 0, "the news are not read");
        assert!(at("tool-bell-count", cx).is_some(), "the agent still counts");
        click_on("menu-row-1", cx);
        assert!(!menu_open(&view, cx), "the list stayed open");
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2, "it leads elsewhere"));
        // The one that has waited longest comes first, and the tooltip counts them.
        set_status(&view, 1, Status::Waiting, cx);
        let order = cx.update(|_, cx| view.read(cx).needing(mono_ms(), cx));
        assert_eq!(order, [2, 1]);
        // Clear empties the news, not the agents: rows 1 and 2, "Earlier", the news, a line.
        click_on("tool-bell", cx);
        click_on("menu-row-6", cx);
        let news = cx.update(|_, cx| view.read(cx).messages.bell.news().len());
        assert_eq!(news, 0, "Clear left them");
        assert!(at("tool-bell-count", cx).is_some());
    }

    /// A message about a pane is titled as the pane is called now; one about what the user did there
    /// keeps its own title.
    #[gpui::test]
    fn a_message_goes_by_the_name_its_pane_has_now(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 3);
        set_status(&view, 3, Status::Done, cx);
        tell(&view, Message::failed("Hand off", "No room").pane(2), cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.converse(3, "a", Some("Fix login"), cx);
                ws.converse(2, "b", Some("Cart"), cx);
            })
        });
        let titles = cx.update(|_, cx| {
            let ws = view.read(cx);
            let title = |e: &bell::Entry| ws.title_now(&e.target, e.by_pane, &e.title, cx);
            ws.messages.bell.news().iter().map(title).collect::<Vec<_>>()
        });
        assert_eq!(titles, ["Hand off", "Fix login"]);
    }

    /// WHEN the bell's list is open THEN no message lies half under it, and what the list said does
    /// not come back after it: only what stands nowhere else does.
    #[gpui::test]
    fn the_open_bell_takes_the_messages_it_lists(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        tell(&view, Message::news("Account", "Switched to work"), cx);
        tell(&view, Message::news("login", "Closed").action("Undo", |_, _, _| {}), cx);
        assert_eq!(lines(&view, cx), ["Switched to work", "Closed"]);
        click_on("tool-bell", cx);
        assert!(menu_open(&view, cx), "no list");
        tell(&view, Message::news("Account", "Switched to home"), cx);
        assert!(at("message-0", cx).is_none(), "one lies at the list");
        cx.simulate_keystrokes("escape");
        assert_eq!(lines(&view, cx), ["Closed", "Switched to home"], "its Undo is nowhere else");
        assert!(at("message-1", cx).is_some());
    }

    /// WHEN a list lies over the window THEN what happened by itself and needs nothing waits until it is
    /// closed, and does not lie on its rows; what has a button shows.
    #[gpui::test]
    fn small_news_waits_for_an_open_list(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.update(|_, cx| crate::bind_all_keys(cx));
        cx.dispatch_action(crate::workspace::OpenPicker { query: String::new() });
        tell(&view, Message::news("3 agents kept running", "").brief(), cx);
        assert!(at("message-0", cx).is_none(), "it lies on the list");
        cx.simulate_keystrokes("escape");
        assert!(at("message-0", cx).is_some(), "it is lost");
        cx.dispatch_action(crate::workspace::OpenPicker { query: String::new() });
        tell(&view, Message::news("login", "Closed").action("Undo", |_, _, _| {}), cx);
        assert!(at("message-1", cx).is_some(), "its Undo is nowhere");
    }

    #[gpui::test]
    fn the_bells_list_closes_on_a_click_beside_it_and_on_escape(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        click_on("tool-bell", cx);
        assert!(menu_open(&view, cx), "no list");
        cx.simulate_click(point(px(600.0), px(400.0)), gpui::Modifiers::none());
        draw(cx);
        assert!(!menu_open(&view, cx), "a click beside it left it open");
        let focused = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
        let before = focused(cx);
        click_on("tool-bell", cx);
        assert!(menu_open(&view, cx), "no list");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!menu_open(&view, cx), "Escape left it open");
        assert_eq!(focused(cx), before, "the keys moved");
    }

    #[test]
    fn the_bell_swings_out_and_back_to_rest() {
        assert_eq!(swing(0.0), 0.0);
        assert!(swing(1.0).abs() < 1e-6);
        let widest = (0..=100).map(|n| swing(n as f32 / 100.0).abs()).fold(0.0, f32::max);
        assert!(widest > 0.2 && widest <= 16f32.to_radians(), "{widest}");
    }

    #[test]
    fn messages_take_the_first_free_place_from_the_top_down() {
        assert_eq!(free_top(40.0, 60.0, 700.0, &[]), Some(40.0));
        // Under what lies there, whatever order it is given in, and into a gap high enough.
        let taken = [(200.0, 260.0), (30.0, 60.0)];
        assert_eq!(free_top(40.0, 60.0, 700.0, &taken), Some(68.0));
        assert_eq!(free_top(40.0, 150.0, 700.0, &taken), Some(268.0));
        assert!(clear(68.0, 60.0, &taken) && !clear(40.0, 60.0, &taken));
        // Nowhere: over the window's end.
        assert_eq!(free_top(40.0, 150.0, 400.0, &taken), None);
    }

    /// The message in the title bar, if one is there: it ends left of the bell and in its bar.
    fn in_bar(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        draw(cx);
        let line = at("message-line", cx)?;
        let (bell, beside) = (at("tool-bell", cx).unwrap(), at("overview-btn", cx).unwrap());
        assert!(line.right() <= bell.left() && line.left() > beside.right(), "{line:?} {bell:?}");
        assert!(line.top() >= bell.top() && line.bottom() <= bell.bottom(), "{line:?} {bell:?}");
        assert!(at("message-0", cx).is_none(), "it is there twice");
        Some(line)
    }

    /// WHEN a message comes THEN it stands at the top right under the header of the pane there,
    /// wherever they type, and in the same place on Home, over Settings and over a dialog. Its ×
    /// is big enough to hit and always there.
    #[gpui::test]
    fn a_message_is_in_the_same_place_whatever_is_in_front(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        let failed = |n: usize| Message::failed("Files", format!("Something happened {n}"));
        tell(&view, failed(0), cx);
        let place = |cx: &mut VisualTestContext| {
            draw(cx);
            draw(cx);
            let card = at("message-0", cx).expect("the message is drawn");
            (card.right(), card.top())
        };
        let panes = place(cx);
        let size = cx.update(|window, _| window.viewport_size());
        assert!(panes.0 > size.width / 2.0 && panes.1 < size.height / 2.0, "{panes:?}");
        let header = at("pane-title-2", cx).expect("pane 2's header");
        assert!(panes.1 >= header.bottom(), "over pane 2's buttons: {panes:?} {header:?}");
        for id in [2, 1] {
            activate(&view, id, cx);
            assert_eq!(place(cx), panes, "it moved with the keyboard in pane {id}");
        }
        let close = at("message-close-0", cx).expect("its \u{d7} hides");
        assert_eq!(close.size, gpui::size(px(CLOSE), px(CLOSE)));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        assert_eq!(place(cx), panes, "over Settings");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.leave_settings(cx);
                ws.show_home(window, cx);
            })
        });
        assert_eq!(place(cx), panes, "on Home");
        cx.update(|window, cx| {
            trunkr_ui::agree(window, cx, "Merge?", "Goes into main.", "Merge", "No", |_, _, _| {})
        });
        assert_eq!(place(cx), panes, "over a dialog");
        assert_eq!(in_bar(cx), None);
        // Its \u{d7} is reached there too, and the dialog stays.
        click_on("message-close-0", cx);
        assert!(lines(&view, cx).is_empty(), "it is out of reach");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// WHEN the user types where the messages stand THEN a message is there all the same.
    #[gpui::test]
    fn a_message_stands_where_somebody_types_too(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        let (shell, _runs) = crate::pane::Shell::silent("");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.open_tab(2, &PaneLaunch::default());
                ws.new_pane(2, shell, PaneLaunch::default(), window, cx);
                ws.activate(2, window, cx);
            })
        });
        draw(cx);
        let row = cx.update(|_, cx| view.read(cx).panes[&2].view.read(cx).cursor_row());
        assert!(row.is_some(), "the terminal has no cursor");
        tell(&view, Message::failed("Files", "Something happened"), cx);
        assert_eq!(in_bar(cx), None);
        assert!(at("message-0", cx).is_some(), "it made way");
    }

    /// WHEN Settings is open THEN a message over it can be read and a click on it goes where it
    /// points, an agent's question can be answered, and the bell's list opens.
    #[gpui::test]
    fn messages_and_the_bell_work_over_settings(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        behind(&view, 2, cx);
        let settings = |open: bool, cx: &mut VisualTestContext| {
            if open {
                cx.update(|window, cx| {
                    view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
                });
                draw(cx);
            }
            cx.update(|_, cx| assert_eq!(view.read(cx).open.settings.is_some(), open));
        };
        settings(true, cx);
        ask_approval(&view, 2, cx);
        draw(cx);
        // The window gets another size under it: the bell went on standing where it had been.
        cx.simulate_resize(gpui::size(px(1100.0), px(700.0)));
        draw(cx);
        cx.update(|window, cx| window.simulate_next_frame(cx));
        let over = at("tool-bell", cx);
        cx.update(|_, cx| {
            let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
            panel.update(cx, |_, cx| cx.emit(SettingsEvent::Closed));
        });
        settings(false, cx);
        assert_eq!(over, at("tool-bell", cx), "beside its place in the bar");
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        settings(true, cx);
        // Its × is a button too, and not a press beside Settings.
        assert!(at("message-0", cx).is_some(), "no message over Settings");
        click_on("message-close-0", cx);
        settings(true, cx);
        click_on("tool-bell", cx);
        assert!(menu_open(&view, cx), "the bell is out of reach");
        click_on("menu-row-1", cx);
        settings(false, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2, "it leads elsewhere"));
        // The same with a click on the message, and of the very pane that lies under Settings.
        settings(true, cx);
        set_status(&view, 2, Status::Working, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.forget_told())
        });
        set_status(&view, 2, Status::Done, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).messages().len(), 1, "nothing was said"));
        click_on("message-0", cx);
        settings(false, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2, "it leads elsewhere"));
    }

    /// WHEN more than one message is there THEN they lie as a pile, the newest in front with how many
    /// lie behind it, and an edge of each of those; the pointer on it, or on an edge, spreads them out
    /// below the one in front, which stays where it is, and they close up once it left. A message
    /// alone is no pile.
    #[gpui::test]
    fn messages_lie_as_a_pile_until_the_pointer_is_on_them(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        tell(&view, Message::failed("One", "Something happened"), cx);
        let alone = at("message-0", cx).expect("the message");
        assert!(at("message-edge-1", cx).is_none() && at("message-more", cx).is_none());
        tell(&view, Message::failed("Two", "Something happened"), cx);
        tell(&view, Message::failed("Three", "Something happened"), cx);
        let front = at("message-2", cx).expect("the newest");
        assert_eq!(front, alone, "it stands elsewhere");
        let hidden = |cx: &mut VisualTestContext| {
            at("message-0", cx).is_none() && at("message-1", cx).is_none()
        };
        assert!(hidden(cx), "the others show whole");
        assert!(at("message-more", cx).is_some(), "how many there are is not said");
        let [one, two] = [1, 2].map(|n| at(format!("message-edge-{n}").leak(), cx).expect("edge"));
        assert!(front.bottom() < one.bottom() && one.bottom() < two.bottom());
        assert!(front.left() < one.left() && one.left() < two.left());

        let edge = point(two.center().x, two.bottom() - px(2.0));
        for on in [front.center(), edge] {
            point_at(on, cx);
            assert_eq!(at("message-2", cx), Some(front), "it moved under the pointer");
            let [below, last] = [1, 0].map(|n| at(format!("message-{n}").leak(), cx).expect("one"));
            assert!(front.bottom() < below.top() && below.bottom() < last.top());
            assert!(at("message-edge-1", cx).is_none() && at("message-more", cx).is_none());
            // Down over all of them they stay.
            point_at(last.center(), cx);
            assert!(!hidden(cx), "they closed up under the pointer");
            point_away(cx);
            assert!(hidden(cx) && at("message-2", cx) == Some(front), "they did not close up");
        }
        // The next one comes to the front.
        a_moment(cx);
        click_on("message-close-2", cx);
        point_away(cx);
        assert_eq!(at("message-1", cx).map(|b| b.origin), Some(front.origin));
        assert!(at("message-edge-1", cx).is_some() && at("message-edge-2", cx).is_none());
    }

    /// WHEN a message comes up where another one is THEN a press meant for that one does nothing, and
    /// a moment later its button works.
    #[gpui::test]
    fn a_press_meant_for_the_message_before_goes_nowhere(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        let pressed = Rc::new(RefCell::new(Vec::new()));
        for name in ["one", "two"] {
            let pressed = pressed.clone();
            let undo = Message::news(name, "Discarded")
                .action("Undo", move |_, _, _| pressed.borrow_mut().push(name));
            tell(&view, undo, cx);
        }
        let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[1].id);
        let button: &'static str = format!("button:message-action-{id}").leak();
        for on in [button, "message-1", "message-close-1"] {
            click_on(on, cx);
            assert!(pressed.borrow().is_empty(), "{on}");
            assert_eq!(cx.update(|_, cx| view.read(cx).messages().len()), 2, "{on}");
        }
        a_moment(cx);
        click_on(button, cx);
        assert_eq!(*pressed.borrow(), ["two"]);
    }

    /// WHEN the window is too low for the pile to open THEN it stays a pile, and no message stands
    /// out of the window.
    #[gpui::test]
    fn a_pile_opens_only_where_all_of_it_fits(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        for n in 1..=3 {
            let m = Message::failed(format!("File {n}"), "Not saved").action("Open", |_, _, _| {});
            tell(&view, m.or("Discard", |_, _, _| {}), cx);
        }
        for (high, opens) in [(400.0, false), (900.0, true)] {
            cx.simulate_resize(gpui::size(px(1000.0), px(high)));
            point_away(cx);
            let front = at("message-2", cx).expect("the newest");
            point_at(front.center(), cx);
            assert_eq!(at("message-edge-1", cx).is_none(), opens, "{high} px");
            let last = at("message-0", cx);
            assert_eq!(last.is_some(), opens, "{high} px");
            assert!(last.is_none_or(|last| last.bottom() <= px(high - EDGE)), "{high} px");
        }
    }

    /// WHEN the pointer goes on to the last message while the pile still opens THEN it stays open.
    #[gpui::test]
    fn a_pile_on_its_way_open_stays_open(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        for n in 1..=3 {
            tell(&view, Message::failed(format!("File {n}"), "Not saved"), cx);
        }
        point_away(cx);
        let front = at("message-2", cx).expect("the newest");
        let slow = Motion { mode: Mode::On, speed: Speed::Slow };
        cx.update(|_, cx| motion::set(cx, slow));
        point_at(front.center(), cx);
        let column = cx.update(|_, cx| view.read(cx).messages.at.get());
        assert!(column.size.height >= front.size.height * 3.0, "only {column:?} counts");
        point_at(column.bottom_right() - point(px(20.0), px(20.0)), cx);
        assert!(cx.update(|_, cx| !view.read(cx).messages.stack.piled()), "it closed again");
    }

    /// WHEN a message goes THEN its words go with it from where they stood: in the middle of the
    /// card, or over the buttons they had.
    #[gpui::test]
    fn the_words_of_a_message_that_goes_stay_where_they_are(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        let short = Message::news("Five agents kept running", "");
        let one = Message::failed("One", "Something happened");
        let wide = Message::failed("Two", "Something happened").action("Open", |_, _, _| {});
        let wide = wide.or("Open beside it", |_, _, _| {});
        for m in [short, one, wide] {
            tell(&view, m, cx);
            a_moment(cx);
            let stood = at("message-head-0", cx).expect("its first line");
            let close = at("message-close-0", cx).expect("its close button").center();
            cx.simulate_mouse_move(close, None, gpui::Modifiers::none());
            let slow = Motion { mode: Mode::On, speed: Speed::Slow };
            cx.update(|_, cx| motion::set(cx, slow));
            cx.simulate_click(close, gpui::Modifiers::none());
            let goes = at("message-head-out", cx).expect("it goes at once");
            assert!((stood.top() - goes.top()).abs() < px(0.6), "{stood:?} went to {goes:?}");
            cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
            draw(cx);
        }
    }

    /// WHEN news lies behind a message that does not go by itself THEN it goes after its time, and
    /// stays marked in the bell: nobody could read it.
    #[gpui::test]
    fn news_that_was_covered_stays_unread(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        tell(&view, Message::news("Shop", "On another branch now"), cx);
        tell(&view, Message::failed("Settings", "Not saved").stays("settings"), cx);
        let before = unread(&view, cx);
        cx.executor().advance_clock(Duration::from_secs(60));
        draw(cx);
        let left = cx.update(|_, cx| view.read(cx).messages());
        assert_eq!(left, [("Settings".to_owned(), "Not saved".to_owned())]);
        assert_eq!(unread(&view, cx), before);
    }

    /// WHEN the pointer leaves the window over a message THEN its last place counts no more, until it
    /// is back.
    #[test]
    fn a_pointer_that_left_the_window_points_at_nothing() {
        let (a, b) = (point(px(5.0), px(5.0)), point(px(9.0), px(5.0)));
        let mut left = Left::default();
        assert!(!left.look(false, a) && !left.is_old(a), "it never was in the window");
        assert!(!left.look(true, a) && !left.is_old(a));
        assert!(left.look(false, a) && left.is_old(a));
        assert!(!left.look(false, a) && left.is_old(a) && !left.is_old(b));
        assert!(!left.look(true, a) && !left.is_old(a), "it is back at the same place");
    }

    /// WHEN several messages lie as a pile THEN each has its whole time in front.
    #[gpui::test]
    fn a_message_behind_another_loses_no_time(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        for n in 1..=2 {
            tell(&view, Message::failed(format!("File {n}"), "Not saved"), cx);
        }
        // Ten seconds each.
        let titles = |cx: &mut VisualTestContext| -> Vec<String> {
            draw(cx);
            let shown = cx.update(|_, cx| view.read(cx).messages());
            shown.into_iter().map(|(title, _)| title).collect()
        };
        cx.executor().advance_clock(Duration::from_secs(11));
        assert_eq!(titles(cx), ["File 1"], "both went at once");
        cx.executor().advance_clock(Duration::from_secs(60));
        assert!(titles(cx).is_empty());
    }

    /// Two messages with a button each, and a hasty second click where the first
    /// one's was presses nothing: the second message stays where it is.
    #[gpui::test]
    fn a_second_click_presses_no_other_messages_button(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        let pressed = Rc::new(RefCell::new(Vec::new()));
        for name in ["one", "two"] {
            let pressed = pressed.clone();
            let undo = Message::news(name, "Discarded")
                .action("Undo", move |_, _, _| pressed.borrow_mut().push(name));
            tell(&view, undo, cx);
        }
        let first = at("message-1", cx).expect("the newest");
        point_at(first.center(), cx);
        let below = at("message-0", cx).expect("two messages");
        let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[1].id);
        let button = at(format!("button:message-action-{id}").leak(), cx).expect("its button");
        a_moment(cx);
        for _ in 0..2 {
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            draw(cx);
        }
        assert_eq!(*pressed.borrow(), ["two"]);
        assert_eq!(at("message-0", cx), Some(below), "the other one moved");
        // The button that went with its message had not taken the keyboard along.
        let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).focus_handle().clone());
        assert!(cx.update(|window, _| pane.is_focused(window)), "the keyboard went elsewhere");
        // The next one comes in under it, and with the pointer away they close up.
        tell(&view, Message::news("three", "Discarded"), cx);
        assert_eq!(at("message-0", cx), Some(below), "the other one moved for the third");
        assert!(at("message-1", cx).expect("the third").top() > below.bottom());
        point_away(cx);
        assert_eq!(at("message-1", cx).expect("the third").top(), first.top());
    }

    /// WHEN several messages with a button wait for the one line in the title bar and the user
    /// presses it twice in a hurry THEN only the message that was read is answered, and the next one
    /// once the pointer moved.
    #[gpui::test]
    fn a_second_click_in_the_title_bar_presses_no_other_messages_button(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.messages.barred = true));
        let pressed = Rc::new(RefCell::new(Vec::new()));
        for name in ["one", "two", "three"] {
            let pressed = pressed.clone();
            let undo = Message::news(name, "Removed")
                .action("Undo", move |_, _, _| pressed.borrow_mut().push(name));
            tell(&view, undo, cx);
        }
        let button = |cx: &mut VisualTestContext| {
            assert!(in_bar(cx).is_some(), "no message in the title bar");
            let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[0].id);
            at(format!("button:message-action-{id}").leak(), cx).expect("its button").center()
        };
        let first = button(cx);
        let click = |cx: &mut VisualTestContext| {
            cx.simulate_click(first, gpui::Modifiers::none());
            draw(cx);
        };
        a_moment(cx);
        click(cx);
        // The pointer is on the next one's button now, and on that message.
        let next = in_bar(cx).expect("the next one");
        assert!(next.contains(&first) && (button(cx) - first).magnitude() < 4.0);
        click(cx);
        assert_eq!(*pressed.borrow(), ["three"]);
        a_moment(cx);
        cx.simulate_click(next.origin + point(px(20.0), px(8.0)), gpui::Modifiers::none());
        assert_eq!(lines(&view, cx).len(), 1, "a click elsewhere on it is for it");
        assert_eq!(*pressed.borrow(), ["three"], "and presses no button");
        a_moment(cx);
        click(cx);
        assert_eq!(*pressed.borrow(), ["three", "one"]);
    }

    /// WHEN a message comes up where the one before was pressed, and the user presses its button there
    /// a second later without having moved THEN it is meant for this one ("Try again", again).
    #[gpui::test]
    fn a_click_a_second_later_is_for_the_message_that_is_there(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.messages.barred = true));
        let pressed = Rc::new(RefCell::new(0));
        let failed = |cx: &mut VisualTestContext| {
            let pressed = pressed.clone();
            let again = Message::failed("shop", "Not cloned")
                .action("Try again", move |_, _, _| *pressed.borrow_mut() += 1);
            tell(&view, again, cx);
            draw(cx);
            let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[0].id);
            at(format!("button:message-action-{id}").leak(), cx).expect("its button").center()
        };
        failed(cx);
        // Its text cuts at the bar's room, which the bell's first frame decides.
        let first = failed(cx);
        cx.simulate_click(first, gpui::Modifiers::none());
        draw(cx);
        assert_eq!(*pressed.borrow(), 1);
        assert!((failed(cx) - first).magnitude() < 4.0);
        cx.simulate_click(first, gpui::Modifiers::none());
        assert_eq!(*pressed.borrow(), 1, "the second click of the one before");
        cx.executor().advance_clock(trunkr_ui::PRESS_REST);
        cx.simulate_click(first, gpui::Modifiers::none());
        assert_eq!(*pressed.borrow(), 2);
    }

    /// WHEN an Undo's time ends while the pointer is on a question's line, and an older question that
    /// had given way comes back THEN the line under the pointer is still the same, and a click there
    /// goes to its pane. The older one lies behind the others again once the pointer left.
    #[gpui::test]
    fn a_message_that_comes_back_moves_none_under_the_pointer(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        for id in [2, 3, 4] {
            behind(&view, id, cx);
            let (target, title) = (Target::Pane(layout::leaf_id(id)), format!("Pane {id}"));
            let mut card = Card::new(Kind::NeedsYou, target, &title, "Asks");
            card.key = Some(format!("asks-{id}"));
            cx.update(|_, cx| view.update(cx, |ws, _| ws.show_message(card, mono_ms())));
        }
        tell(&view, Message::news("shop", "Removed").action("Undo", |_, _, _| {}), cx);
        let titles = |cx: &mut VisualTestContext| -> Vec<String> {
            let shown = cx.update(|_, cx| view.read(cx).messages());
            shown.into_iter().map(|(title, _)| title).collect()
        };
        assert_eq!(titles(cx), ["Pane 3", "Pane 4", "shop"], "the Undo has no place");
        let front = at("message-2", cx).expect("three messages");
        // The pointer goes over the pile and down to the second one.
        let second = |cx: &mut VisualTestContext| {
            point_at(front.center(), cx);
            let second = at("message-1", cx).expect("they did not spread out");
            point_at(second.center(), cx);
            cx.executor().advance_clock(Duration::from_secs(60));
            draw(cx);
            second
        };
        let under = second(cx);
        assert_eq!(titles(cx), ["Pane 2", "Pane 3", "Pane 4"], "it did not come back");
        assert_eq!(at("message-2", cx), Some(under), "another one stands there");
        assert!(at("message-0", cx).expect("the older one").top() > under.bottom());
        point_away(cx);
        assert_eq!(at("message-2", cx).expect("the newest").top(), front.top());
        assert!(at("message-0", cx).is_none(), "the older one is in front");
        // The same again, and a click.
        tell(&view, Message::news("shop", "Removed").action("Undo", |_, _, _| {}), cx);
        let under = second(cx);
        cx.simulate_click(under.center(), gpui::Modifiers::none());
        draw(cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 4, "it went elsewhere"));
    }

    /// The messages and the agents' questions stand beside the side panel, so its
    /// head with the menu button and the field for the commit message stay free. The panes left of it
    /// make room, a narrow window narrower messages.
    #[gpui::test]
    fn messages_stand_clear_of_the_side_panel(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        tell(&view, Message::news("Files", "Something happened"), cx);
        let free = at("message-0", cx).expect("the message is drawn");
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.side.show(super::super::side_panel::SideTab::Git);
                cx.notify();
            })
        });
        let as_wide = |wide: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(wide), px(600.0)));
            draw(cx);
            draw(cx);
            // A narrow window puts the panel away: it stays where the user opens it again.
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.side.show(super::super::side_panel::SideTab::Git);
                    cx.notify();
                })
            });
            draw(cx);
            draw(cx);
        };
        for wide in [1100.0, 760.0, 700.0] {
            as_wide(wide, cx);
            let panes = cx.update(|_, cx| view.read(cx).panes_area());
            assert!(f32::from(panes.right()) < wide - 100.0, "no side panel at {wide}: {panes:?}");
            let card = at("message-0", cx).expect("the message is drawn");
            assert!(card.right() <= panes.right(), "over the panel at {wide}: {card:?} {panes:?}");
            assert!(card.left() >= panes.left(), "over the sidebar at {wide}: {card:?} {panes:?}");
            assert!(card.size.width <= free.size.width);
        }
        // All the buttons of one stay in it, in rows where it is narrow.
        as_wide(640.0, cx);
        let mut m = Message::news("Files", "Not opened").stays("test");
        for label in ["Discard", "Copy text"] {
            m = m.or(label, |_, _, _| {});
        }
        tell(&view, m.action("Open", |_, _, _| {}), cx);
        let id = cx.update(|_, cx| view.read(cx).last_message()).unwrap();
        let card = at("message-1", cx).expect("the message is drawn");
        assert!(card.size.width < free.size.width, "not narrow: {card:?}");
        for key in ["or", "or-too", "action"] {
            let button = at(format!("button:message-{key}-{id}").leak(), cx).expect(key);
            assert!(
                card.contains(&button.origin) && card.contains(&button.bottom_right()),
                "{key}"
            );
        }
    }

    /// A message's time runs only while the user can see it: not in a window behind another. Over
    /// Settings it is seen as anywhere else.
    #[gpui::test]
    fn a_messages_time_stands_while_nobody_sees_it(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let long = Duration::from_secs(60);
        let wait = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.executor().advance_clock(long);
            lines(&view, cx).len()
        };
        let settings = |open: bool, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| match &ws.open.settings {
                    Some((panel, _)) if !open => {
                        panel.update(cx, |_, cx| cx.emit(SettingsEvent::Closed))
                    }
                    _ => ws.open_settings(&OpenSettings, window, cx),
                });
            });
            draw(cx);
            cx.update(|_, cx| assert_eq!(view.read(cx).open.settings.is_some(), open));
        };
        tell(&view, Message::news("Files", "Something happened"), cx);
        assert_eq!(wait(cx), 1, "gone while the window was in the background");
        activate_window(cx);
        settings(true, cx);
        assert_eq!(wait(cx), 0, "it outlived its time over Settings");
        settings(false, cx);
        assert_eq!(unread(&view, cx), 0, "news that was in front of the user is read");
    }

    /// What the user closed offers itself again, a tab as a pane. The offer is no news for the bell,
    /// and gives way to the next close's or goes once the tab is back.
    #[gpui::test]
    fn whatever_was_closed_offers_an_undo(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        for id in [3, 4] {
            behind(&view, id, cx);
        }
        let close = |index: usize, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.close_tab_at(index, window, cx));
            });
            cx.run_until_parked();
        };
        let tabs = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).tabs.count());
        close(2, cx);
        close(0, cx);
        let said = |cx: &mut VisualTestContext| {
            let said = cx.update(|_, cx| view.read(cx).messages());
            said.into_iter().map(|(title, _)| title).collect::<Vec<_>>()
        };
        assert_eq!((tabs(cx), said(cx)), (1, vec!["Tab closed".to_owned()]), "one offer");
        assert_eq!(unread(&view, cx), 0, "it is in the bell");
        a_moment(cx);
        let undo = cx.update(|_, cx| view.read(cx).messages.undo).expect("no Undo");
        click_on(format!("button:message-action-{undo}").leak(), cx);
        assert_eq!((tabs(cx), lines(&view, cx)), (2, vec![]), "Undo brought nothing back");
        cx.update(|_, cx| assert_eq!(view.read(cx).panes_in_tab(1).len(), 2));
        // One pane of it is no different.
        let pane = cx.update(|_, cx| view.read(cx).panes_in_tab(1)[0]);
        let name = cx.update(|_, cx| view.read(cx).pane_label(pane, cx).to_string());
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane_of(pane, window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let closed = ("Pane closed".to_owned(), name);
        assert_eq!(cx.update(|_, cx| view.read(cx).messages()), [closed], "after the question");
        a_moment(cx);
        let undo = cx.update(|_, cx| view.read(cx).messages.undo).expect("no Undo");
        click_on(format!("button:message-action-{undo}").leak(), cx);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).panes_in_tab(1).len(), 2, "the pane is not back");
        });
        for id in cx.update(|_, cx| view.read(cx).panes.keys().copied().collect::<Vec<_>>()) {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(id, window, cx)));
        }
    }

    /// #688: the pointer over an agent's message dims every pane but its own and lights its row in
    /// the sidebar, until it leaves or the message goes.
    #[gpui::test]
    fn a_message_points_at_its_pane_while_hovered(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 2);
        let about = || Message::failed("Two", "Stopped with an error").pane(2);
        tell(&view, about(), cx);
        let card = at("message-0", cx).expect("the message is drawn");
        let hover = |at: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            draw(cx);
            draw(cx);
        };
        let marks = |cx: &mut VisualTestContext| {
            let mut seen = |what: &str| cx.debug_bounds(what.to_owned().leak()).is_some();
            (seen("ask-dim-1"), seen("ask-dim-2"), seen("pane-row-lit-2"))
        };
        assert_eq!(marks(cx), (false, false, false));
        hover(card.center(), cx);
        assert_eq!(marks(cx), (true, false, true), "over it: pane 1 dims, 2's row lights");
        // A tab that lists no pane rows (folded here) lights the pane's chip instead.
        let fold = |folded: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let key = ws.tabs.tab_key(0).unwrap();
                    ws.sidebar.tabs.set(key, !folded, true);
                    cx.notify();
                })
            });
            draw(cx);
        };
        fold(true, cx);
        assert!(cx.debug_bounds("pane-chip-lit-2").is_some(), "the pane's chip is not lit");
        fold(false, cx);
        assert!(cx.debug_bounds("pane-chip-2").is_none(), "a listing tab has a chip");
        let beside = point(px(4.0), card.center().y);
        hover(beside, cx);
        assert_eq!(marks(cx), (false, false, false), "the pointer left");
        hover(card.center(), cx);
        // It goes with the pointer on it: no hover-out comes, and nothing stays dimmed, not even
        // when the pane's next message comes up with the pointer elsewhere.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let id = ws.messages.stack.visible()[0].id;
                ws.take_message(id, cx).expect("it is up");
            })
        });
        draw(cx);
        assert_eq!(marks(cx), (false, false, false), "it went, the marks stayed");
        hover(beside, cx);
        tell(&view, about(), cx);
        assert_eq!(marks(cx), (false, false, false), "the next one dimmed without a hover");
    }

    /// #394: settings that could not be saved come with no click before them: said once, for as
    /// long as that holds, and again when it fails again.
    #[gpui::test]
    fn unsaved_settings_are_said_until_a_save_works(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        // Messages for agents off: the app's own still come.
        cx.update(|_, cx| {
            let mut pulse = crate::config::setting_value(cx, "pulse").cloned().unwrap_or_default();
            pulse["inAppNotifications"] = false.into();
            crate::config::set_setting(cx, "pulse", pulse);
        });
        let said = super::super::SAVE_FAILED;
        let failed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.session_not_saved(cx)));
        };
        failed(cx);
        failed(cx);
        assert_eq!(lines(&view, cx), [said], "said once");
        cx.update(|_, cx| assert!(!view.read(cx).overlay.read(cx).flash_showing(), "a flash"));
        cx.executor().advance_clock(Duration::from_secs(600));
        assert_eq!(lines(&view, cx), [said], "it went by itself");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.session_saved("saved".into(), cx)));
        assert!(lines(&view, cx).is_empty(), "it outlived the save that worked");
        assert_eq!(unread(&view, cx), 0, "it is over, and still counts");
        failed(cx);
        assert_eq!(lines(&view, cx), [said]);
        // Its × takes it away.
        let card = at("message-0", cx).expect("the message is drawn");
        cx.simulate_mouse_move(card.center(), None, gpui::Modifiers::none());
        click_on("message-close-0", cx);
        assert!(lines(&view, cx).is_empty(), "the × left it");
    }

    fn sign_in(cx: &mut VisualTestContext) {
        cx.update(|_, cx| crate::account::testing::signed_in_without_server(cx));
        draw(cx);
    }

    fn sign_out(cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            cx.update_global::<crate::account::Account, _>(|a, _| {
                a.state = trunkr_account::AuthState::logged_out();
            });
        });
        draw(cx);
    }

    /// #394: a sign-out by the server comes on its own and stays until the user is signed in
    /// again; a click opens the account's page. The user's own Sign out needs no word.
    #[gpui::test]
    fn a_sign_out_by_the_server_stays_and_ones_own_says_nothing(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        let said = super::super::SIGNED_OUT;
        sign_in(cx);
        sign_out(cx);
        assert_eq!(lines(&view, cx), [said]);
        // Sign out clicked once the server had signed this device out: its mark goes with it.
        cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        sign_out(cx);
        sign_in(cx);
        assert!(lines(&view, cx).is_empty(), "it outlived the sign-out");
        sign_in(cx);
        cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        sign_out(cx);
        assert!(lines(&view, cx).is_empty(), "the user's own Sign out is told");
        sign_in(cx);
        sign_out(cx);
        assert_eq!(lines(&view, cx), [said], "the old Sign out hid the server's");
        click_on("message-0", cx);
        cx.update(|_, cx| assert!(view.read(cx).open.settings.is_some(), "it leads nowhere"));
    }

    /// #1087: a deletion's sign-out leaves its message standing, whether the server's answer
    /// or the sign-out comes first; after a failed deletion the server's sign-out is a message.
    #[gpui::test]
    fn a_deleted_account_is_said_whichever_comes_first(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        let deleted = |cx: &mut VisualTestContext| {
            tell(&view, Message::news("Account", "Deleted"), cx);
        };
        let by_hand = |cx: &mut VisualTestContext| {
            sign_in(cx);
            cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        };
        // The answer, then the sign-out.
        by_hand(cx);
        deleted(cx);
        sign_out(cx);
        assert_eq!(lines(&view, cx), ["Deleted"]);
        // The sign-out, then the answer.
        by_hand(cx);
        sign_out(cx);
        deleted(cx);
        assert_eq!(lines(&view, cx), ["Deleted"], "told twice, or the sign-out too");
        // A failed deletion takes its mark: the server's next sign-out is a message.
        by_hand(cx);
        cx.update(|_, cx| crate::account::take_logout_by_hand(cx));
        sign_out(cx);
        assert_eq!(lines(&view, cx), ["Deleted", super::super::SIGNED_OUT]);
    }

    /// From a view that is not the workspace, after its own update: three at most, the newest last;
    /// what there is no room for is in the bell.
    #[gpui::test]
    fn no_more_than_three_messages_show(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, 1);
        for n in 1..=4 {
            cx.update(|window, cx| {
                say(window, cx, Message::news("Files", format!("Message {n}")));
            });
        }
        assert_eq!(lines(&view, cx), ["Message 2", "Message 3", "Message 4"]);
        let kept = cx.update(|_, cx| view.read(cx).messages.bell.news().len());
        assert_eq!(kept, 4, "the bell lacks one");
        point_at(at("message-2", cx).expect("the newest").center(), cx);
        click_on("message-0", cx);
        assert_eq!(lines(&view, cx), ["Message 3", "Message 4"]);
    }
}
