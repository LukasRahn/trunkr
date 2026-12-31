//! Who answers and how, in one card: the agent, its model, how hard it thinks, what it may do.
//! Another agent is only looked at until the user starts it; the freest mode takes a second click.
//!
//! The agent's own state is the truth: a click asks the agent for a change, and what is painted
//! follows what the chat says then. Here is what a click, a drag and a key mean; [`draw`] paints the
//! card and [`chip`] the switch in the field it is pulled out of.

mod chip;
mod draw;
mod effort;
mod models;

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, canvas, deferred, div, point, px,
};
use trunkr_chat::claude::{ULTRA_LEVEL, ULTRACODE};
use trunkr_chat::families::{self, Family};
use trunkr_chat::model::{Chat, Mode, Model};
use trunkr_chat::offer::{self, Choice};
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::placement::Align;
use trunkr_ui::{
    FieldLook, MenuFamily, Place, Popup, TextField, TextFieldEvent, TextFieldOptions, menu_anchor,
    open_dropdown, text_input_actions as text,
};

use super::stage::{Paints, Rect, Stage, found};
use super::{Card, ChatEvent, ChatView, offers};
use crate::pane::ChatAsks;

pub(super) use chip::Chip;
use draw::{Memory, Plan, Scenery};
use models::decks;

const WIDE: f32 = 660.0;
/// Between the card and the message field.
const GAP: f32 = tokens::SPACE_XS;
/// More models than this are searched.
const MANY: usize = 24;
/// More families than this have no room beside each other.
const FAMILIES: usize = 5;
/// This far behind the last level a drag turns Ultracode on, and this far back it lets go of it.
const CATCHES: f32 = 22.0;
const LETS_GO: f32 = 12.0;

/// What a click on the card is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Click {
    /// By its place in the row.
    Agent(usize),
    /// By its place in the agent's list.
    Model(usize),
    Efforts,
    Ultracode,
    Mode(usize),
    TurnOn,
    Start,
    Account,
    Find,
}

/// What the keys are at. What the agent may do is a click's to change, so it is none of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Agent,
    Model,
    Effort,
}

impl Row {
    fn next(self, back: bool) -> Row {
        match (self, back) {
            (Row::Agent, false) | (Row::Effort, true) => Row::Model,
            (Row::Model, false) | (Row::Agent, true) => Row::Effort,
            (Row::Effort, false) | (Row::Model, true) => Row::Agent,
        }
    }
}

/// How the models stand on the stage.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shows {
    /// Each family as a card, the one in use with a drawer of its versions.
    Decks,
    /// A card each: the agent has few, or few were found.
    Tiles(Vec<usize>),
    /// Cells in rows: many.
    Grid(Vec<usize>),
    /// There are none: what is said in their place.
    Words(SharedString),
}

/// What a press or a drag on the field of the efforts means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Level(usize),
    Ultracode,
    Stays,
}

/// What an arrow key does.
#[derive(Clone, Copy, Debug)]
enum Does {
    Look(&'static AgentDef),
    Model(usize),
    Level(usize),
    Ultracode,
    /// The ring that says what Enter takes goes to this one of the models shown.
    Cursor(usize),
}

/// What the card shows, read anew in every frame.
struct Facts<'a> {
    /// The agent of this chat; `agents` begins with it.
    own: &'static AgentDef,
    /// What is told here is the looked-at agent's: this chat's own, or one that ran here before.
    known: bool,
    agents: Vec<&'static AgentDef>,
    /// What its account is called, where it has others to go on with.
    account: Option<SharedString>,
    models: &'a [Model],
    families: Vec<Family>,
    /// What the agent calls the model in use, which its list may not have.
    model: Option<&'a str>,
    now: Option<usize>,
    /// The model the agent takes by itself.
    default: Option<usize>,
    /// How hard the model in use can think, without Ultracode, and where that is now.
    levels: Vec<&'a str>,
    level: Option<usize>,
    /// Some model of the agent has Ultracode; the one in use has it; it is on.
    offers: bool,
    can: bool,
    ultra: bool,
    modes: &'a [Mode],
    mode: Option<usize>,
    /// What stands in the finder.
    find: String,
}

impl<'a> Facts<'a> {
    fn of(
        chat: &'a Chat,
        known: bool,
        agents: Vec<&'static AgentDef>,
        account: Option<SharedString>,
        find: String,
    ) -> Facts<'a> {
        let has = |m: &Model| m.efforts.iter().any(|e| e == ULTRACODE);
        let used = chat.model_now();
        let efforts = used.map(|m| m.efforts.as_slice()).unwrap_or_default();
        let levels: Vec<&str> =
            efforts.iter().map(String::as_str).filter(|e| *e != ULTRACODE).collect();
        let ultra = chat.effort.as_deref() == Some(ULTRACODE);
        let effort = if ultra { Some(ULTRA_LEVEL) } else { chat.effort.as_deref() };
        Facts {
            own: agents[0],
            known,
            agents,
            account,
            models: &chat.models,
            families: families::families(&chat.models),
            model: chat.model.as_deref(),
            now: model_at(chat),
            default: families::default(&chat.models),
            level: effort.and_then(|effort| levels.iter().position(|level| *level == effort)),
            levels,
            offers: chat.models.iter().any(has),
            can: used.is_some_and(has),
            ultra,
            modes: &chat.modes,
            mode: chat.modes.iter().position(|m| chat.mode.as_deref() == Some(m.id.as_str())),
            find,
        }
    }
}

/// `Extra high` for `xhigh`.
pub(super) fn effort_words(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_owned(),
        _ => {
            let mut letters = effort.chars();
            letters.next().map_or(String::new(), |c| c.to_uppercase().chain(letters).collect())
        }
    }
}

/// What a level is good for, where it is one that is known.
fn effort_says(effort: &str) -> Option<&'static str> {
    Some(match effort {
        "low" => "Answers fast, thinks little",
        "medium" => "Thinks a little first",
        "high" => "Thinks it through",
        "xhigh" => "For hard problems, takes longer",
        "max" => "Takes all the time it needs",
        _ => return None,
    })
}

const ULTRA_SAYS: &str = "Extra high, and shares work out to many agents";

fn model_at(chat: &Chat) -> Option<usize> {
    let now = chat.model_now()?;
    let at = chat.models.iter().position(|m| m.id == now.id)?;
    // The default is the model it stands for, where the list has that.
    if chat.models[at].id == "default" {
        families::default(&chat.models).or(Some(at))
    } else {
        Some(at)
    }
}

/// A model's name, and who serves it where its name or its id says so (`openrouter/Kimi K3`).
fn served(model: &Model) -> (&str, Option<&str>) {
    match (model.name.split_once('/'), model.id.split_once('/')) {
        (Some((from, name)), _) => (name.trim(), Some(from.trim())),
        (None, Some((from, _))) => (&model.name, Some(from)),
        (None, None) => (&model.name, None),
    }
}

/// How the models stand in a stage `room` wide; `lead` is the one in use when the card opened.
fn shows(f: &Facts, look: &AgentDef, room: f32, narrow: bool, lead: Option<usize>) -> Shows {
    if !f.known {
        return Shows::Words(format!("Its models show once {} runs.", look.name).into());
    }
    if f.families.is_empty() {
        let words = f.model.unwrap_or("Its models show once it runs.");
        return Shows::Words(words.to_owned().into());
    }
    let mut all = families::search(f.models, &f.find);
    if !f.find.trim().is_empty() {
        let few = if narrow { 3 } else { 4 };
        let few = (1..=few).contains(&all.len());
        return if few { Shows::Tiles(all) } else { Shows::Grid(all) };
    }
    if all.len() <= 4 {
        return Shows::Tiles(all);
    }
    let counts: Vec<usize> = f.families.iter().map(|family| family.models.len()).collect();
    let used = f.now.and_then(|now| f.families.iter().position(|x| x.models.contains(&now)));
    let fits = || decks(room, &counts, used.unwrap_or(0), narrow).is_some();
    if all.len() <= MANY && counts.len() <= FAMILIES && fits() {
        return Shows::Decks;
    }
    if let Some(at) = lead.and_then(|lead| all.iter().position(|m| *m == lead)) {
        all[..=at].rotate_right(1);
    }
    Shows::Grid(all)
}

/// How many cells stand beside each other.
fn columns(narrow: bool) -> usize {
    if narrow { 2 } else { 3 }
}

/// What the pointer means at `x` in the field of the efforts, whose levels stand at `stops`.
/// `moved`: it is dragged.
fn reaches(x: f32, stops: &[f32], can: bool, ultra: bool, moved: bool) -> Reach {
    let Some(last) = stops.last() else { return Reach::Stays };
    let over = x - last;
    if can && !ultra && over > CATCHES {
        return Reach::Ultracode;
    }
    // It is held until the pointer is back at the levels.
    if ultra && moved && over > LETS_GO {
        return Reach::Stays;
    }
    let far = |at: &usize| (stops[*at] - x).abs();
    let nearest = (0..stops.len()).min_by(|a, b| far(a).total_cmp(&far(b)));
    nearest.map_or(Reach::Stays, Reach::Level)
}

/// The level that counts once Ultracode is off: the one from `before` it, where the model has it.
fn back_to(before: Option<&str>, levels: &[String]) -> String {
    let before = before.filter(|before| levels.iter().any(|level| level == before));
    before.unwrap_or(ULTRA_LEVEL).to_owned()
}

/// What an arrow to `(x, y)` does in `row`. `cursor`: which of the models found Enter would take.
fn steps_to(
    row: Row,
    (x, y): (isize, isize),
    look: &AgentDef,
    shows: &Shows,
    f: &Facts,
    cursor: usize,
    narrow: bool,
) -> Option<Does> {
    let next = |at: Option<usize>, by: isize, n: usize| match at {
        Some(at) => at.checked_add_signed(by).filter(|at| *at < n),
        None => (n > 0).then_some(0),
    };
    let finds = !f.find.trim().is_empty();
    match row {
        Row::Agent => {
            let at = f.agents.iter().position(|def| def.id == look.id);
            next(at, x + y, f.agents.len()).map(|at| Does::Look(f.agents[at]))
        }
        _ if !f.known => None,
        Row::Effort => {
            let by = if x != 0 { x } else { -y };
            if f.ultra {
                return (by < 0).then_some(Does::Ultracode);
            }
            let last = f.level.is_some_and(|at| at + 1 == f.levels.len());
            if by > 0 && last && f.can {
                return Some(Does::Ultracode);
            }
            next(f.level, by, f.levels.len()).map(Does::Level)
        }
        Row::Model => match shows {
            Shows::Words(_) => None,
            Shows::Grid(all) | Shows::Tiles(all) if finds || matches!(shows, Shows::Grid(_)) => {
                let beside = if matches!(shows, Shows::Grid(_)) { columns(narrow) } else { 1 };
                let to = cursor.saturating_add_signed(x + y * beside as isize);
                (!all.is_empty()).then(|| Does::Cursor(to.min(all.len() - 1)))
            }
            Shows::Grid(all) | Shows::Tiles(all) => {
                let at = f.now.and_then(|now| all.iter().position(|m| *m == now));
                next(at, x + y, all.len()).map(|at| Does::Model(all[at]))
            }
            Shows::Decks => {
                let of = f.now.and_then(|now| {
                    let holds = |family: &Family| family.models.iter().position(|m| *m == now);
                    f.families.iter().enumerate().find_map(|(i, x)| holds(x).map(|at| (i, at)))
                });
                match of {
                    Some((family, at)) if x == 0 => {
                        let models = &f.families[family].models;
                        next(Some(at), y, models.len()).map(|at| Does::Model(models[at]))
                    }
                    _ => next(of.map(|(family, _)| family), x, f.families.len())
                        .map(|family| Does::Model(f.families[family].models[0])),
                }
            }
        },
    }
}

/// Another agent as it was when it last ran here: what is chosen in it counts once it starts.
struct Draft {
    chat: Chat,
    /// How hard it was to think before Ultracode.
    before: Option<String>,
}

/// The pointer holds the knob of the efforts.
struct Drag {
    /// The level it was at.
    from: Option<String>,
    x: f32,
    moved: bool,
}

pub(super) struct Picker {
    stage: Stage,
    memory: Memory,
    /// `false`: it is on its way back into the chip.
    open: bool,
    /// The agent looked at.
    look: &'static AgentDef,
    /// What is known of it, where it is not the chat's own.
    draft: Option<Draft>,
    row: Row,
    /// The last thing done here was done with a key: where the keys are shows.
    by_keys: bool,
    /// Has the keys as long as the card is open; seen only while something is looked for.
    find: Entity<TextField>,
    finds: bool,
    cursor: usize,
    /// The first row that shows, of how many there can be, and how many show.
    scroll: usize,
    scrolls: usize,
    rows: usize,
    wheel: f32,
    /// The freest mode, which waits for "Turn on".
    full: Option<String>,
    over: Option<Click>,
    pressed: Option<Click>,
    /// Where the pointer is on the card.
    pointer: Option<f32>,
    drag: Option<Drag>,
    /// The model in use when it opened: it leads a long list, which stays as it is.
    lead: Option<usize>,
    /// Where the card was painted, and what is where on it.
    at: Rc<Cell<Bounds<Pixels>>>,
    places: Vec<(Rect, Click)>,
    stops: Vec<f32>,
    finder: Rect,
    account: Option<Rect>,
    _typed: Subscription,
}

impl Picker {
    fn new(
        look: &'static AgentDef,
        find: Entity<TextField>,
        typed: Subscription,
        chat: &Chat,
    ) -> Picker {
        Picker {
            stage: Stage::default(),
            memory: Memory::of(&Facts::of(chat, true, vec![look], None, String::new())),
            open: true,
            look,
            draft: None,
            row: Row::Model,
            by_keys: false,
            find,
            finds: false,
            cursor: 0,
            scroll: 0,
            scrolls: 0,
            rows: 1,
            wheel: 0.0,
            full: None,
            over: None,
            pressed: None,
            pointer: None,
            drag: None,
            lead: None,
            at: Rc::default(),
            places: Vec::new(),
            stops: Vec::new(),
            finder: (0.0, 0.0, 1.0, 1.0),
            account: None,
            _typed: typed,
        }
    }

    /// It comes out of the chip, or turns back on its way in.
    fn opens(&mut self, look: &'static AgentDef, row: Row, lead: Option<usize>) {
        (self.open, self.look, self.row, self.lead) = (true, look, row, lead);
        (self.finds, self.by_keys, self.full) = (false, false, None);
        (self.cursor, self.scroll) = (0, 0);
        self.memory.opens(self.stage.time);
    }

    /// Nothing of it can be clicked any more; what it showed goes with it.
    pub(super) fn closes(mut self: Box<Self>) -> Box<Self> {
        self.open = false;
        (self.over, self.pressed, self.pointer, self.drag) = (None, None, None, None);
        self
    }

    /// Whether Esc first goes back within it.
    fn goes_back(&self, own: &AgentDef) -> bool {
        self.finds || self.full.is_some() || self.look.id != own.id
    }

    fn local(&self, at: Point<Pixels>) -> (f32, f32) {
        let at = at - self.at.get().origin;
        (f32::from(at.x), f32::from(at.y))
    }

    /// What the last line says, and whether it warns.
    fn says(&self, f: &Facts) -> (SharedString, bool) {
        let mode = |at: usize| {
            let mode = &f.modes[at];
            let also = if mode.restarts { "; the agent restarts for it" } else { "" };
            (SharedString::from(format!("{}{also}", mode.about)), mode.full)
        };
        if let Some(at) = self.full.as_ref().and_then(|id| f.modes.iter().position(|m| m.id == *id))
        {
            return mode(at);
        }
        let own = self.look.id == f.own.id;
        let quiet = |words: &str| Some((SharedString::from(words.to_owned()), false));
        let over = match self.over {
            Some(Click::Mode(at)) if at < f.modes.len() => Some(mode(at)),
            Some(Click::Model(at)) => {
                f.models.get(at).map(|model| (self.model_says(at, model, f).into(), false))
            }
            Some(Click::Ultracode) if f.can => quiet(ULTRA_SAYS),
            Some(Click::Ultracode) => quiet("Needs a model with Extra high"),
            Some(Click::Efforts) if f.ultra => quiet(ULTRA_SAYS),
            Some(Click::Efforts) => {
                f.level.and_then(|at| effort_says(f.levels[at])).and_then(quiet)
            }
            Some(Click::Account) => quiet("Switch account: the same conversation goes on"),
            // Its name may not show in the row.
            Some(Click::Agent(at)) if own => f.agents.get(at).and_then(|def| quiet(def.name)),
            _ => None,
        };
        over.filter(|(words, _)| !words.is_empty()).unwrap_or_else(|| match f.mode {
            _ if !own => ("Goes on in a new chat, with a summary".into(), false),
            Some(at) => mode(at),
            None => (SharedString::default(), false),
        })
    }

    /// All that is known of a model, with its name where the card had no room for that.
    fn model_says(&self, at: usize, model: &Model, f: &Facts) -> String {
        let (name, from) = served(model);
        let named = from.is_some() || model.about.is_empty() || self.memory.cut.contains(&at);
        let default = (f.default == Some(at)).then_some("The default");
        let name = named.then_some(name);
        let parts = [default, name, from, Some(model.about.as_str())];
        let parts: Vec<&str> = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect();
        parts.join(" \u{b7} ")
    }
}

impl ChatView {
    /// The other agents of this device that can talk in a chat or a terminal.
    pub(super) fn others<'a>(
        &self,
        cx: &'a App,
    ) -> impl Iterator<Item = &'static AgentDef> + use<'a> {
        let own = self.agent.id;
        crate::agents::found(cx).iter().map(|(def, _)| *def).filter(move |def| def.id != own)
    }

    fn facts<'a>(
        &'a self,
        look: &AgentDef,
        draft: Option<&'a Draft>,
        find: String,
        cx: &App,
    ) -> Facts<'a> {
        let agents = std::iter::once(self.agent).chain(self.others(cx)).collect();
        let account = self.accounts.as_ref().map(|accounts| accounts.own.clone());
        let known = draft.is_some() || look.id == self.agent.id;
        let chat = draft.map_or(self.chat(), |draft| &draft.chat);
        Facts::of(chat, known, agents, account, find)
    }

    /// The chat the card chooses in: this one, or the draft of the agent looked at.
    fn seen(&self) -> &Chat {
        let draft = match &self.card {
            Some(Card::Picker(picker)) => picker.draft.as_ref(),
            _ => None,
        };
        draft.map_or(self.chat(), |draft| &draft.chat)
    }

    fn draft(&mut self) -> Option<&mut Draft> {
        self.picker().and_then(|picker| picker.draft.as_mut())
    }

    /// Whether another agent is looked at of which nothing is known.
    fn sees_nothing(&mut self) -> bool {
        let own = self.agent.id;
        self.picker().is_some_and(|picker| picker.look.id != own && picker.draft.is_none())
    }

    fn draft_of(&self, def: &AgentDef, cx: &mut App) -> Option<Draft> {
        let offer = offers::of(def.id, cx).filter(|_| def.id != self.agent.id)?;
        Some(Draft { chat: offer.draft(), before: None })
    }

    pub(super) fn open_picker(
        &mut self,
        look: Option<&'static AgentDef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut picker = self.chip.leaves.take().unwrap_or_else(|| {
            let find =
                cx.new(|cx| TextField::new(TextFieldOptions::default(), cx).look(FieldLook::Bare));
            let typed = cx.subscribe(&find, |this, find, e: &TextFieldEvent, cx| {
                let some = !find.read(cx).text(cx).is_empty();
                if let Some(picker) = this.picker().filter(|_| matches!(e, TextFieldEvent::Changed))
                {
                    (picker.finds, picker.cursor, picker.scroll) = (some, 0, 0);
                    if some {
                        picker.row = Row::Model;
                    }
                    cx.notify();
                }
            });
            Box::new(Picker::new(self.agent, find, typed, self.chat()))
        });
        let row = if look.is_some() { Row::Agent } else { Row::Model };
        let look = look.unwrap_or(self.agent);
        picker.draft = self.draft_of(look, cx);
        let lead = model_at(picker.draft.as_ref().map_or(self.chat(), |draft| &draft.chat));
        picker.opens(look, row, lead);
        let find = picker.find.clone();
        find.update(cx, |find, cx| find.set_text("", cx));
        self.open_card(Card::Picker(picker), window, cx);
        window.focus(&find.focus_handle(cx), cx);
        // Another list of agents may be there since the last look.
        crate::agents::look(cx);
    }

    fn picker(&mut self) -> Option<&mut Picker> {
        match &mut self.card {
            Some(Card::Picker(picker)) => Some(picker),
            _ => None,
        }
    }

    // ---- what is chosen --------------------------------------------------------------------------

    /// The finder is empty again, and the models stand as before.
    fn found_enough(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.picker() else { return };
        (picker.finds, picker.cursor, picker.scroll) = (false, 0, 0);
        let find = picker.find.clone();
        find.update(cx, |find, cx| find.set_text("", cx));
        self.ring_on_the_chosen(cx);
        cx.notify();
    }

    /// The keys go on from the model that is chosen.
    fn ring_on_the_chosen(&mut self, cx: &mut Context<Self>) {
        let Some((Shows::Grid(all) | Shows::Tiles(all), _)) = self.picker_shows(cx) else { return };
        let chosen = model_at(self.seen());
        let at = all.iter().position(|at| Some(*at) == chosen);
        if let Some((at, picker)) = at.zip(self.picker()) {
            picker.cursor = at;
        }
    }

    fn pick_model(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.sees_nothing() {
            return;
        }
        let Some(id) = self.seen().models.get(at).map(|m| m.id.clone()) else { return };
        match self.draft() {
            Some(draft) => {
                offer::take_model(&mut draft.chat, &id);
                cx.notify();
            }
            None => self.set_model(&id, cx),
        }
        self.ring_on_the_chosen(cx);
    }

    pub(super) fn pick_effort(&mut self, effort: &str, cx: &mut Context<Self>) {
        if self.sees_nothing() {
            return;
        }
        if let Some(draft) = self.draft() {
            draft.chat.effort = Some(effort.to_owned());
            cx.notify();
        } else if self.chat().effort.as_deref() != Some(effort) {
            self.talk.engine.set_now(epoch_now_ms());
            self.talk.engine.set_effort(effort);
            self.keep_pick(|picks| picks.effort = Some(effort.to_owned()), cx);
            self.changed(cx);
        }
    }

    /// The efforts of the model in use, without Ultracode; whether it has that; whether it is on.
    pub(super) fn levels(&self) -> (Vec<String>, bool, bool) {
        let mut all = self.seen().model_now().map(|m| m.efforts.clone()).unwrap_or_default();
        let before = all.len();
        all.retain(|effort| effort != ULTRACODE);
        let can = all.len() < before;
        (all, can, self.seen().effort.as_deref() == Some(ULTRACODE))
    }

    /// Where the effort goes back to once Ultracode is off.
    fn before(&mut self) -> &mut Option<String> {
        if let Some(Card::Picker(picker)) = &mut self.card
            && let Some(draft) = &mut picker.draft
        {
            return &mut draft.before;
        }
        &mut self.chip.before
    }

    pub(super) fn toggle_ultracode(&mut self, cx: &mut Context<Self>) {
        let (levels, can, on) = self.levels();
        if on {
            let to = back_to(self.before().as_deref(), &levels);
            self.pick_effort(&to, cx);
        } else if can {
            let from = self.seen().effort.clone();
            self.pick_effort(ULTRACODE, cx);
            *self.before() = from;
        }
    }

    /// `sure`: this is the click on "Turn on".
    pub(super) fn pick_mode(&mut self, id: &str, sure: bool, cx: &mut Context<Self>) {
        let Some(mode) = self.chat().modes.iter().find(|m| m.id == id).cloned() else { return };
        let on = self.chat().mode.as_deref() == Some(id);
        if let Some(picker) = self.picker() {
            let waits = picker.full.take().is_some_and(|full| full == mode.id);
            if mode.full && !on && !sure {
                // Once more on the mode itself takes the question back.
                picker.full = (!waits).then_some(mode.id);
                return cx.notify();
            }
        }
        if !on && mode.restarts {
            return cx.emit(ChatEvent::Asks(ChatAsks::FullAccess));
        }
        if !on {
            self.talk.engine.set_now(epoch_now_ms());
            self.talk.engine.set_mode(id);
            self.changed(cx);
        }
        cx.notify();
    }

    fn look_at(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        let draft = self.draft_of(def, cx);
        let lead = model_at(draft.as_ref().map_or(self.chat(), |draft| &draft.chat));
        if let Some(picker) = self.picker().filter(|picker| picker.look.id != def.id) {
            (picker.look, picker.draft, picker.lead) = (def, draft, lead);
            picker.full = None;
        }
        self.found_enough(cx);
    }

    fn start_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.agent.id;
        let Some(def) = self.picker().map(|p| p.look).filter(|def| def.id != own) else { return };
        let choice = self.draft().map(|draft| Choice::of(&draft.chat));
        self.close_card(window, cx);
        cx.emit(ChatEvent::Asks(ChatAsks::HandTo(def, choice)));
    }

    // ---- the pointer -----------------------------------------------------------------------------

    fn picker_press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The finder keeps the keys.
        window.prevent_default();
        cx.stop_propagation();
        let from = self.seen().effort.clone();
        let Some(picker) = self.picker() else { return };
        window.focus(&picker.find.focus_handle(cx), cx);
        let at = picker.local(e.position);
        picker.by_keys = false;
        picker.pressed = found(&picker.places, at).copied();
        if picker.pressed == Some(Click::Efforts) {
            picker.row = Row::Effort;
            picker.drag = Some(Drag { from, x: at.0, moved: false });
            self.reach(at.0, cx);
        }
        cx.notify();
    }

    fn picker_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker() else { return };
        let at = picker.local(e.position);
        (picker.pointer, picker.by_keys) = (Some(at.0), false);
        if e.pressed_button != Some(MouseButton::Left) {
            picker.drag = None;
        }
        match &mut picker.drag {
            Some(drag) => {
                drag.moved |= (at.0 - drag.x).abs() > 2.0;
                self.reach(at.0, cx);
            }
            None => picker.over = found(&picker.places, at).copied(),
        }
        cx.notify();
    }

    /// The knob goes to where the pointer is.
    fn reach(&mut self, x: f32, cx: &mut Context<Self>) {
        let (levels, can, on) = self.levels();
        let Some(picker) = self.picker() else { return };
        let Some(drag) = &picker.drag else { return };
        let from = drag.from.clone();
        match reaches(x, &picker.stops, can, on, drag.moved) {
            Reach::Level(at) => {
                if let Some(level) = levels.get(at) {
                    self.pick_effort(level, cx);
                }
            }
            Reach::Ultracode => {
                self.pick_effort(ULTRACODE, cx);
                // Not the last level, which the drag only passed.
                *self.before() = from;
            }
            Reach::Stays => {}
        }
    }

    fn picker_release(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker() else { return };
        picker.drag = None;
        let at = found(&picker.places, picker.local(e.position)).copied();
        let click = picker.pressed.take().filter(|pressed| Some(*pressed) == at);
        cx.notify();
        match click {
            Some(Click::Agent(at)) => {
                let def = std::iter::once(self.agent).chain(self.others(cx)).nth(at);
                if let Some(def) = def {
                    self.look_at(def, cx);
                }
            }
            Some(Click::Model(at)) => {
                picker.row = Row::Model;
                self.pick_model(at, cx);
                self.found_enough(cx);
            }
            Some(Click::Ultracode) => self.toggle_ultracode(cx),
            Some(Click::Mode(at)) => {
                if let Some(id) = self.chat().modes.get(at).map(|m| m.id.clone()) {
                    self.pick_mode(&id, false, cx);
                }
            }
            Some(Click::TurnOn) => {
                if let Some(id) = picker.full.clone() {
                    self.pick_mode(&id, true, cx);
                }
            }
            Some(Click::Start) => self.start_other(window, cx),
            Some(Click::Account) => self.open_accounts(e.position, window, cx),
            Some(Click::Find) => (picker.finds, picker.row) = (true, Row::Model),
            Some(Click::Efforts) | None => {}
        }
    }

    /// The agent's other accounts: the whole conversation goes on under the one picked.
    fn open_accounts(&self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(accounts) = self.accounts.clone() else { return };
        // The list reads the workspace, which may be at work on this very view: only once it is not.
        window.defer(cx, move |window, cx| {
            let rows = (accounts.list)(cx);
            open_dropdown(window, cx, MenuFamily::Floating, at, rows);
            let show = Box::new(trunkr_ui::refill_menu(window, cx));
            (accounts.again)(show, window, cx);
        });
    }

    fn picker_wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(picker) = self.picker() else { return };
        let by = match e.delta {
            // A notch is a row.
            ScrollDelta::Lines(by) if by.y == 0.0 => return,
            ScrollDelta::Lines(by) => -by.y.signum(),
            ScrollDelta::Pixels(by) => {
                picker.wheel -= f32::from(by.y) / 30.0;
                let rows = picker.wheel.trunc();
                picker.wheel -= rows;
                rows
            }
        };
        let to = picker.scroll.saturating_add_signed(by as isize).min(picker.scrolls);
        if picker.scroll != to {
            (picker.scroll, picker.by_keys) = (to, false);
            cx.notify();
        }
    }

    // ---- the keys --------------------------------------------------------------------------------

    /// What the finder does not take for itself. Letters go on to it.
    pub(super) fn picker_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = self.agent;
        let Some(picker) = self.picker() else { return };
        let (held, words) = (e.keystroke.modifiers, !picker.find.read(cx).text(cx).is_empty());
        let here = picker.look.id == own.id || picker.draft.is_some();
        match e.keystroke.key.as_str() {
            "escape" if !picker.goes_back(own) => self.close_card(window, cx),
            "escape" if picker.finds => self.found_enough(cx),
            "escape" if picker.full.is_some() => picker.full = None,
            "escape" => self.look_at(own, cx),
            "enter" => self.picker_enter(window, cx),
            "tab" => (picker.row, picker.by_keys) = (picker.row.next(held.shift), true),
            "space" if !words => {
                picker.by_keys = true;
                if here && picker.row == Row::Effort {
                    self.toggle_ultracode(cx);
                }
            }
            // Another agent's models are not known: there is nothing to find.
            _ if !here && !held.modified() => {}
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Takes the model the ring is around, and is done with this agent. Nothing starts by a key.
    fn picker_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.agent.id;
        let Some((shows, cursor)) = self.picker_shows(cx) else { return };
        let Some(picker) = self.picker() else { return };
        let (finds, home) = (picker.finds, picker.look.id == own);
        // Only one that shows its ring.
        let rings = finds || picker.by_keys;
        let hit = match &shows {
            Shows::Grid(all) if rings => all.get(cursor),
            Shows::Tiles(all) if finds => all.get(cursor),
            _ => None,
        };
        if let Some(at) = hit {
            self.pick_model(*at, cx);
        } else if matches!(&shows, Shows::Grid(all) if all.is_empty()) {
            return;
        }
        // Another agent waits for the click on its button.
        match home {
            true => self.close_card(window, cx),
            false => self.found_enough(cx),
        }
    }

    /// How the models stand now, and which of them Enter takes.
    fn picker_shows(&self, cx: &App) -> Option<(Shows, usize)> {
        let Some(Card::Picker(picker)) = &self.card else { return None };
        let find = picker.find.read(cx).text(cx).to_string();
        let plan = Plan::of(card_wide(self.field_at.get()), f32::MAX);
        let f = self.facts(picker.look, picker.draft.as_ref(), find, cx);
        Some((shows(&f, picker.look, plan.room(), plan.narrow, picker.lead), picker.cursor))
    }

    fn picker_arrow(&mut self, by: (isize, isize), cx: &mut Context<Self>) {
        let narrow = Plan::of(card_wide(self.field_at.get()), f32::MAX).narrow;
        let Some((shows, cursor)) = self.picker_shows(cx) else { return };
        let Some(picker) = self.picker() else { return };
        picker.by_keys = true;
        let Some(Card::Picker(picker)) = &self.card else { return };
        let find = picker.find.read(cx).text(cx).to_string();
        let f = self.facts(picker.look, picker.draft.as_ref(), find, cx);
        let does = steps_to(picker.row, by, picker.look, &shows, &f, cursor, narrow);
        match does {
            Some(Does::Look(def)) => self.look_at(def, cx),
            Some(Does::Model(at)) => self.pick_model(at, cx),
            Some(Does::Level(at)) => {
                if let Some(level) = self.levels().0.get(at) {
                    self.pick_effort(level, cx);
                }
            }
            Some(Does::Ultracode) => self.toggle_ultracode(cx),
            Some(Does::Cursor(at)) => {
                if let Some(picker) = self.picker() {
                    let row = at / columns(narrow);
                    let first = (row + 1).saturating_sub(picker.rows);
                    (picker.cursor, picker.scroll) = (at, picker.scroll.clamp(first, row));
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// An arrow in the finder is the card's, but for one that picks the IME's candidate.
    fn takes_arrow(&mut self, by: (isize, isize), cx: &mut Context<Self>) {
        if self.picker().is_some_and(|picker| !picker.find.read(cx).is_composing(cx)) {
            cx.stop_propagation();
            self.picker_arrow(by, cx);
        }
    }

    // ---- where it stands -------------------------------------------------------------------------

    /// The card over the message field, or what is still seen of it on its way back.
    pub(super) fn render_picker(
        &mut self,
        window: &mut Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mut picker = match self.card.take() {
            Some(Card::Picker(picker)) => picker,
            other => {
                self.card = other;
                self.chip.leaves.take()?
            }
        };
        let (field, chip) = (self.field_at.get(), self.chip_at.get());
        let edge = GAP + tokens::MENU_EDGE;
        let over = f32::from(field.top()) - edge;
        let under = f32::from(window.viewport_size().height - field.bottom()) - edge;
        // Over the field, as low as it has to be; under it where that has more room.
        let below = Plan::of(card_wide(field), over).high > over && under > over;
        let plan = Plan::of(card_wide(field), if below { under } else { over });
        picker.begin(cx.reduce_motion());
        let find = picker.find.read(cx).text(cx).to_string();
        let draft = picker.draft.take();
        let facts = self.facts(picker.look, draft.as_ref(), find, cx);
        let sheet = picker.draw(&Scenery {
            facts: &facts,
            p: Paints::of(t),
            t,
            plan,
            window,
            chip: (f32::from(chip.left() - field.left()), f32::from(chip.size.width)),
            below,
        });
        picker.draft = draft;
        if picker.ends() {
            window.request_animation_frame();
        }
        let mut sheet = sheet?;
        let place = match below {
            true => Place::At(point(field.left(), field.bottom() + px(GAP))),
            false => Place::Above(point(field.left(), field.top() - px(GAP))),
        };
        let card = div().relative().w(px(plan.wide)).h(px(plan.high));
        if !picker.open {
            self.chip.leaves = Some(picker);
            let card = card.child(sheet.paint().absolute().size_full());
            return Some(deferred(Popup::new(place).child(card)).into_any_element());
        }
        picker.places = sheet.places();
        let card = self.picker_hands(card, &picker, cx).child(sheet.paint().absolute().size_full());
        let card = picker_parts(card, &picker);
        self.card = Some(Card::Picker(picker));
        Some(deferred(Popup::new(place).child(card)).into_any_element())
    }

    /// The pointer and the keys on the card.
    fn picker_hands(
        &self,
        card: gpui::Div,
        picker: &Picker,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let hand = picker.over.is_some_and(|over| over != Click::Find) || picker.drag.is_some();
        card.id("chat-picker")
            .debug_selector(|| "chat-picker".into())
            .occlude()
            .cursor_default()
            .when(hand, |d| d.cursor_pointer())
            .on_key_down(cx.listener(Self::card_key))
            .capture_action(
                cx.listener(|this, _: &text::Left, _, cx| this.takes_arrow((-1, 0), cx)),
            )
            .capture_action(
                cx.listener(|this, _: &text::Right, _, cx| this.takes_arrow((1, 0), cx)),
            )
            .capture_action(cx.listener(|this, _: &text::Up, _, cx| this.takes_arrow((0, -1), cx)))
            .capture_action(cx.listener(|this, _: &text::Down, _, cx| this.takes_arrow((0, 1), cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::picker_press))
            .on_mouse_move(cx.listener(Self::picker_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::picker_release))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(picker) = this.picker() {
                        (picker.drag, picker.pressed) = (None, None);
                        cx.notify();
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(Self::picker_wheel))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if let Some(picker) = this.picker().filter(|_| !over) {
                    (picker.over, picker.pointer) = (None, None);
                    cx.notify();
                }
            }))
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, window, cx| {
                // The chip's own click closes it.
                if !this.chip_at.get().contains(&e.position) {
                    this.close_card(window, cx);
                }
            }))
    }
}

/// How wide the card over `field` is.
fn card_wide(field: Bounds<Pixels>) -> f32 {
    WIDE.min(f32::from(field.size.width))
}

fn spot((x, y, w, h): Rect) -> gpui::Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}

/// What lies on the painting: the finder's field, what the accounts hang off, and names for tests.
fn picker_parts(card: gpui::Stateful<gpui::Div>, picker: &Picker) -> gpui::Stateful<gpui::Div> {
    let at = picker.at.clone();
    // Until something is looked for, the field only has the keys.
    let (x, y, w, h) = picker.finder;
    let field = spot((x, y, if picker.finds { w } else { 1.0 }, h))
        .overflow_hidden()
        .text_size(px(tokens::UI_FONT_SM))
        .line_height(px(h))
        .when(!picker.finds, |d| d.opacity(0.0))
        .child(picker.find.clone());
    let named = |click: Click| match click {
        Click::Agent(at) => format!("pick-agent-{at}"),
        Click::Model(at) => format!("pick-model-{at}"),
        Click::Efforts => "pick-efforts".to_owned(),
        Click::Ultracode => "pick-ultracode".to_owned(),
        Click::Mode(at) => format!("pick-mode-{at}"),
        Click::TurnOn => "pick-turn-on".to_owned(),
        Click::Start => "pick-start".to_owned(),
        Click::Account => "pick-account".to_owned(),
        Click::Find => "pick-find".to_owned(),
    };
    let efforts = picker.places.iter().find(|(_, click)| *click == Click::Efforts);
    let stops = efforts.map(|((_, y, _, h), _)| {
        let stop = |(i, x): (usize, &f32)| {
            spot((x - 8.0, *y, 16.0, *h)).debug_selector(|| format!("pick-effort-{i}"))
        };
        picker.stops.iter().enumerate().map(stop).collect::<Vec<_>>()
    });
    card.child(canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
        .child(field)
        .children(picker.account.map(|at| spot(at).child(menu_anchor(Align::Left))))
        .when(cfg!(debug_assertions), |d| {
            d.children(
                picker.places.iter().map(|(at, click)| spot(*at).debug_selector(|| named(*click))),
            )
            .children(stops.into_iter().flatten())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVELS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", ULTRACODE];

    fn agent(id: &str) -> &'static AgentDef {
        trunkr_core::agents::find(id).unwrap()
    }

    fn chat(names: &[&str], effort: &str) -> Chat {
        let model = |name: &&str| Model {
            id: name.to_lowercase().replace(' ', "-"),
            resolved: name.to_lowercase(),
            name: (*name).to_owned(),
            about: String::new(),
            efforts: match name.starts_with("Haiku") {
                true => Vec::new(),
                false => LEVELS.map(str::to_owned).into(),
            },
        };
        let models: Vec<Model> = names.iter().map(model).collect();
        let mut chat = Chat::default();
        chat.model = models.first().map(|m| m.id.clone());
        (chat.models, chat.effort) = (models, Some(effort.to_owned()));
        chat
    }

    fn facts<'a>(chat: &'a Chat, find: &str) -> Facts<'a> {
        Facts::of(chat, true, vec![agent("claude"), agent("codex")], None, find.to_owned())
    }

    const CLAUDE: [&str; 6] =
        ["Opus 5.6", "Fable 5.2", "Sonnet 5.6", "Haiku 5.5", "Opus 5.5", "Opus 5"];

    fn shown(chat: &Chat, look: &str, find: &str) -> Shows {
        shows(&facts(chat, find), agent(look), 636.0, false, model_at(chat))
    }

    /// WHEN a level is clicked or dragged to THEN the nearest one counts.
    #[test]
    fn a_drag_along_the_efforts_stops_at_the_nearest() {
        let stops = [24.0, 135.0, 247.0, 358.0, 470.0];
        let at = |x| reaches(x, &stops, true, false, true);
        let all = [at(-9.0), at(24.0), at(79.0), at(80.0), at(480.0)];
        assert_eq!(all, [0, 0, 0, 1, 4].map(Reach::Level));
        assert_eq!(reaches(5.0, &[], true, false, true), Reach::Stays);
        assert_eq!(
            (effort_words("xhigh"), effort_words("low")),
            ("Extra high".into(), "Low".into())
        );
    }

    /// WHEN the knob is pushed on behind the last level THEN Ultracode turns on, and is held until
    /// the pointer is back at the levels. A model without it stops at its last level.
    #[test]
    fn a_drag_past_the_last_level_is_ultracode() {
        let stops = [24.0, 470.0];
        assert_eq!(reaches(490.0, &stops, true, false, true), Reach::Level(1));
        assert_eq!(reaches(493.0, &stops, true, false, true), Reach::Ultracode);
        assert_eq!(reaches(493.0, &stops, false, false, true), Reach::Level(1));
        assert_eq!(reaches(484.0, &stops, true, true, true), Reach::Stays);
        assert_eq!(reaches(481.0, &stops, true, true, true), Reach::Level(1));
        // A click on a level ends it.
        assert_eq!(reaches(24.0, &stops, true, true, false), Reach::Level(0));
    }

    /// WHEN Ultracode is turned off THEN the level from before it counts again.
    #[test]
    fn ultracode_goes_back_to_the_level_before() {
        let levels: Vec<String> = LEVELS[..5].iter().map(|l| (*l).to_owned()).collect();
        assert_eq!(back_to(Some("medium"), &levels), "medium");
        assert_eq!(back_to(None, &levels), "xhigh");
        assert_eq!(back_to(Some("gone"), &levels), "xhigh");
    }

    /// WHEN Ultracode is on THEN it is no level of its own: the levels show Extra high.
    #[test]
    fn ultracode_is_no_level() {
        let chat = chat(&CLAUDE, ULTRACODE);
        let f = facts(&chat, "");
        assert_eq!((f.levels.len(), f.level), (5, Some(3)));
        assert!(f.ultra && f.can && f.offers);
    }

    /// WHEN the card opens THEN each family is a card, with its versions in a drawer, the newest on
    /// top; few models are a card each, many are cells with the one in use in front.
    #[test]
    fn the_stage_follows_how_many_there_are() {
        let some = chat(&CLAUDE, "high");
        assert_eq!(shown(&some, "claude", ""), Shows::Decks);
        assert_eq!(facts(&some, "").families[0].models, [0, 4, 5]);
        let few = chat(&["GPT-5.5", "GPT-5.4", "GPT-5.4 mini"], "high");
        assert_eq!(shown(&few, "claude", ""), Shows::Tiles(vec![0, 1, 2]));
        let names: Vec<String> = (0..30).map(|i| format!("Model{i} 1")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut many = chat(&names, "high");
        many.model = Some("model7-1".into());
        let Shows::Grid(all) = shown(&many, "claude", "") else { panic!("no grid") };
        assert_eq!((all.len(), &all[..3]), (30, &[7, 0, 1][..]));
    }

    /// WHEN letters are typed THEN the models that have them show, and none is an empty grid.
    #[test]
    fn typing_finds() {
        let chat = chat(&CLAUDE, "high");
        assert_eq!(shown(&chat, "claude", "opus"), Shows::Tiles(vec![0, 4, 5]));
        assert_eq!(shown(&chat, "claude", "zzz"), Shows::Grid(vec![]));
    }

    /// WHEN an agent is looked at that never ran here THEN nothing of it can be chosen, by no key
    /// either.
    #[test]
    fn an_agent_that_never_ran_is_only_looked_at() {
        let chat = chat(&CLAUDE, "high");
        let f = Facts { known: false, ..facts(&chat, "") };
        let shows = shows(&f, agent("codex"), 636.0, false, None);
        assert_eq!(shows, Shows::Words("Its models show once Codex runs.".into()));
        for row in [Row::Model, Row::Effort] {
            for by in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                assert!(steps_to(row, by, agent("codex"), &shows, &f, 0, false).is_none());
            }
        }
        let back = steps_to(Row::Agent, (-1, 0), agent("codex"), &shows, &f, 0, false);
        assert!(matches!(back, Some(Does::Look(def)) if def.id == "claude"));
    }

    /// WHEN another agent ran here before THEN its model and effort are chosen before it starts, the
    /// chat's own stay, and only the click on the button starts it, with what was chosen.
    #[gpui::test]
    fn another_agent_starts_with_what_was_chosen_for_it(cx: &mut gpui::TestAppContext) {
        let config =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
        });
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| {
            ChatView::new(agent("claude"), folder.path().into(), None, 13.0, cx)
        });
        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|window, cx| {
            let to = asked.clone();
            cx.subscribe(&view, move |_, event: &ChatEvent, _| {
                if let ChatEvent::Asks(ChatAsks::HandTo(def, choice)) = event {
                    to.borrow_mut().push((def.id, choice.clone()));
                }
            })
            .detach();
            let offer = |chat| offer::Offer::of(&chat).unwrap();
            offers::learn("codex", &offer(chat(&["GPT-5.5", "GPT-5.4"], "max")), cx);
            view.update(cx, |view, cx| {
                view.open_picker(None, window, cx);
                assert!(!view.sees_nothing());
                view.look_at(agent("gemini"), cx);
                assert!(view.sees_nothing());
                view.pick_effort("low", cx);
                view.look_at(agent("codex"), cx);
                view.pick_model(1, cx);
                view.toggle_ultracode(cx);
                assert_eq!(view.seen().effort.as_deref(), Some(ULTRACODE));
                view.toggle_ultracode(cx);
                assert_eq!(view.seen().effort.as_deref(), Some("max"));
                view.pick_effort("low", cx);
                assert_eq!((&view.chat().model, &view.chat().effort), (&None, &None));
                view.picker_enter(window, cx);
                assert!(matches!(view.card, Some(Card::Picker(_))), "a key starts nothing");
                view.start_other(window, cx);
                assert!(view.card.is_none());
            });
        });
        let choice =
            Choice { model: Some("gpt-5.4".into()), effort: Some("low".into()), mode: None };
        assert_eq!(*asked.borrow(), [("codex", Some(choice))]);
        // Among many, Enter after a click leaves the one clicked, and the arrows go on from it.
        let names: Vec<String> = (0..30).map(|i| format!("Model{i} 1")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        cx.update(|window, cx| {
            offers::learn("codex", &offer::Offer::of(&chat(&names, "max")).unwrap(), cx);
            view.update(cx, |view, cx| {
                view.open_picker(Some(agent("codex")), window, cx);
                view.pick_model(5, cx);
                for _ in 0..2 {
                    view.picker_enter(window, cx);
                    assert_eq!(view.seen().model.as_deref(), Some("model5-1"));
                }
                view.picker().unwrap().row = Row::Model;
                view.picker_arrow((1, 0), cx);
                view.picker_enter(window, cx);
                assert_eq!(view.seen().model.as_deref(), Some("model6-1"));
            });
        });
    }

    /// WHEN Tab is pressed THEN it goes around agent, model and effort: what the agent may do is
    /// never reached by a key.
    #[test]
    fn the_keys_stop_above_the_permission() {
        let mut row = Row::Model;
        let mut seen = Vec::new();
        for _ in 0..3 {
            row = row.next(false);
            seen.push(row);
            assert_eq!(row.next(true).next(false), row);
        }
        assert_eq!(seen, [Row::Effort, Row::Agent, Row::Model]);
    }

    /// WHEN an arrow is pressed on the models THEN left and right go to the next family's newest,
    /// up and down through the versions of the one in use.
    #[test]
    fn the_arrows_walk_through_families_and_versions() {
        let mut chat = chat(&CLAUDE, "max");
        let go = |chat: &Chat, row, by| {
            steps_to(row, by, agent("claude"), &Shows::Decks, &facts(chat, ""), 0, false)
        };
        assert!(matches!(go(&chat, Row::Model, (1, 0)), Some(Does::Model(1))));
        assert!(matches!(go(&chat, Row::Model, (0, 1)), Some(Does::Model(4))));
        assert!(go(&chat, Row::Model, (-1, 0)).is_none());
        // Behind the last level comes Ultracode, and before it that goes off.
        assert!(matches!(go(&chat, Row::Effort, (1, 0)), Some(Does::Ultracode)));
        assert!(matches!(go(&chat, Row::Effort, (-1, 0)), Some(Does::Level(3))));
        chat.effort = Some(ULTRACODE.into());
        assert!(matches!(go(&chat, Row::Effort, (-1, 0)), Some(Does::Ultracode)));
        assert!(go(&chat, Row::Effort, (1, 0)).is_none());
    }

    #[test]
    fn who_serves_a_model_is_said_beside_it() {
        let mut model = chat(&["Kimi K3"], "").models.remove(0);
        assert_eq!(served(&model), ("Kimi K3", None));
        model.id = "groq/kimi-k3".into();
        assert_eq!(served(&model), ("Kimi K3", Some("groq")));
        model.name = "Groq/Kimi K3".into();
        assert_eq!(served(&model), ("Kimi K3", Some("Groq")));
    }
}
