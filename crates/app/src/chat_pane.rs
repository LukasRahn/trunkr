//! A chat with a coding agent in place of its terminal: the agent runs without a screen of its
//! own, over its pipes, and what it says shows as messages, folded work, changed lines, questions
//! and the subagents and commands that run beside it. The rules of a conversation are
//! `trunkr_chat`'s; here are the process, the keys and the drawing. The pane around it, its account,
//! its name and its state stay the workspace's ([`crate::workspace`]'s `chat`).
//!
//! What an agent says is data: shown, bounded, never run. A question of its is answered by a click
//! of the user's alone.

mod ask;
mod back;
mod composer;
mod down;
mod end;
mod entry;
mod field_menu;
mod files;
mod flow;
mod foot;
mod glance;
mod keys;
mod library;
mod lit;
mod look;
mod made;
mod marks;
pub(crate) mod menus;
mod offers;
mod own;
mod page_foot;
mod page_keys;
mod page_notes;
mod pasted;
mod picker;
mod picks;
pub(crate) mod pictures;
mod pins;
mod popup;
mod program;
mod rail;
mod reach;
mod reel;
mod review;
pub(crate) mod rich;
mod said;
mod sign_in;
pub(crate) mod stage;
#[cfg(test)]
mod standing;
pub(crate) mod stills;
mod tasks;
mod turns;
mod unsent;
mod viewer;
mod words;

pub(crate) use glance::ChatLook;
pub(crate) use marks::ring;
pub(crate) use menus::popover;
pub(crate) use words::Words;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, Focusable, FollowMode, InteractiveElement, IntoElement, ListAlignment, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas, div, list, px,
    relative,
};
use trunkr_chat::engine::{Engine, Message, Starting};
use trunkr_chat::model::{Answer, Chat, Phase};
use trunkr_chat::offer::{Choice, Offer};
use trunkr_chat::picture::Data;
use trunkr_chat::rows::{self, Folds, Row};
use trunkr_chat::talk::Talk;
use trunkr_chat::text::Block;
use trunkr_chat::trail::is_command;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::zoom::ZoomIntent;
use trunkr_holder::journal::Entry as Said;
use trunkr_pulse::{Agent, PulseInfo};
use trunkr_ui::text_input_actions as text;

use crate::folder_move;
use crate::found::FoundLook;
use crate::pane::{ChatAsks, Face};
use trunkr_ui::{MenuItem, TextArea, TextFieldEvent, chrome, hsla, ui_font};

pub(crate) use program::Program;
pub(crate) use review::bindings;
use rich::{At, Paper, Span, Texts};

/// The most a line of the conversation is wide: longer ones are hard to read.
const COLUMN: f32 = 780.0;
/// How far above and below what is in view the list knows its rows.
const OVERDRAW: f32 = 600.0;
/// The agent's lines are taken in at most this often: a frame each is enough to look alive.
const BEAT: Duration = Duration::from_millis(30);
/// Lines taken in one go.
const BATCH: usize = 400;

pub(crate) enum ChatEvent {
    /// What the agent does, for all that shows a pane's state.
    Status(Box<PulseInfo>),
    /// Something of the user's went to it, or they answered it.
    Typed,
    /// A message of the user's own went to it.
    Prompted,
    /// A key went into it: the user is at it.
    Looked,
    /// What the user wrote and no agent has read is another now, or may be.
    Unsent,
    /// What the agent was picked to be changed ([`ChatView::picks`]).
    Picked,
    /// Something its workspace does.
    Asks(ChatAsks),
    Zoom(ZoomIntent),
    /// Something went to the clipboard.
    Copied,
}

/// What a start brings: the agent's side of the conversation with what was said before, and its
/// program.
pub(crate) struct Started {
    pub engine: Box<dyn Engine>,
    pub running: Program,
    /// The conversation it goes on with.
    pub talk: Option<String>,
}

/// Where a chat's agent works.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ground {
    pub folder: PathBuf,
    /// `None`: no repository, or one git may not be asked about yet.
    pub checkout: Option<Checkout>,
}

type Rows = Rc<dyn Fn(&mut App) -> Vec<MenuItem>>;
type Show = Box<dyn Fn(Vec<MenuItem>, &mut Window, &mut App)>;
type Again = Rc<dyn Fn(Show, &mut Window, &mut App)>;

/// The accounts a chat's agent has beside the one it is on.
#[derive(Clone)]
pub(crate) struct Accounts {
    /// What the one it is on is called.
    pub own: SharedString,
    /// All of them to pick from, each with what is left of its plan. A pick takes the conversation
    /// there, after a question.
    pub list: Rows,
    /// The same list is up: it is shown again once it was found out what is left.
    pub again: Again,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checkout {
    /// What tells it from every other one: its notes are kept under that.
    pub root: String,
    /// The branch, or the commit where there is none.
    pub branch: String,
    pub worktree: bool,
    /// How many files are not committed, and the lines in them added and removed.
    pub files: usize,
    pub lines: (u64, u64),
}

/// One start of a chat, which counts until the next one.
pub(crate) struct Turn(Arc<AtomicU64>, u64);

impl Turn {
    pub(crate) fn is_mine(&self) -> bool {
        self.0.load(Ordering::SeqCst) == self.1
    }
}

/// A chosen stretch of text, from where the drag began to where it is.
struct Pick {
    from: (At, usize),
    to: (At, usize),
}

/// Parsed Markdown by place and entry, with the length it was parsed at.
type Pages = HashMap<(Option<String>, u64), (usize, Rc<Vec<Block>>)>;

pub(crate) struct ChatView {
    agent: &'static AgentDef,
    kind: Agent,
    talk: Talk,
    running: Option<Program>,
    /// Its last program, which may not have ended yet.
    leaves: Option<trunkr_process::Gone>,
    /// How often it was started: only the last one counts.
    starts: Arc<AtomicU64>,
    /// What it is told first.
    first: Option<String>,
    /// Its agent ran on without the app, and said something last then: what waited in the chat goes
    /// on with it.
    stood: Option<u64>,
    /// What was chosen for it before it starts.
    choice: Option<Choice>,
    picks: picks::Picks,
    /// What the agent offered when it was looked at last.
    offered: Option<Offer>,
    /// The folder it works in.
    folder: PathBuf,
    /// Where the files are that the conversation names, as it may be older than a folder's name.
    moves: Moves,
    ground: Ground,
    accounts: Option<Accounts>,
    composer: Entity<TextArea>,
    shots: Vec<composer::Shot>,
    /// Enter was pressed before all of them were read: then it goes, now or in its turn.
    sends: Option<bool>,
    pasted: Vec<pasted::Pasted>,
    from_pages: page_notes::FromPages,
    /// How many pictures and texts went along so far.
    along: u64,
    /// The messages sent from here, for Up in the empty field; how far back it is.
    said: Vec<said::Said>,
    recalled: Option<usize>,
    /// The pictures and texts over the field that came with that one: they go with it too.
    brought: Vec<u64>,
    popup: Option<popup::Popup>,
    files: files::Files,
    library: library::Library,
    /// The picture whose path the pointer was on last.
    look: Option<look::Seen>,
    list: ListState,
    shown: Vec<(Row, u64)>,
    folds: HashMap<Option<String>, Folds>,
    /// The subagent or command whose own page shows.
    place: Option<String>,
    tasks_open: bool,
    /// The list shows those of earlier messages too.
    tasks_before: bool,
    todos_open: bool,
    /// The workflows opened over the field.
    flows_open: HashSet<String>,
    pages: RefCell<Pages>,
    texts: Rc<RefCell<Texts>>,
    pick: Option<Pick>,
    dragging: bool,
    ask: ask::AskState,
    signing_in: Option<sign_in::SigningIn>,
    shelf: pictures::Shelf,
    stills: stills::Stills,
    made: made::Made,
    lit: Option<lit::Lit>,
    /// How many pictures came since the start.
    came: u64,
    rail: rail::Rail,
    /// What stands over the chat until a choice is made.
    card: Option<Card>,
    viewer: Option<viewer::Viewer>,
    /// Has the keys while a card or a picture lies over the chat.
    over: FocusHandle,
    /// What the open menu speaks of.
    about: Option<menus::About>,
    pins: pins::Pins,
    turns: turns::Turns,
    away: end::Away,
    /// The turn under the pointer.
    over_turn: Option<u64>,
    /// The newest question seen: another one closes what lies over the chat.
    asked: Option<u64>,
    /// Where things stood in the last frame.
    body: Rc<Cell<Bounds<Pixels>>>,
    field_at: Rc<Cell<Bounds<Pixels>>>,
    chip_at: Rc<Cell<Bounds<Pixels>>>,
    chip: picker::Chip,
    ring_at: Rc<Cell<Bounds<Pixels>>>,
    /// The last word about its state.
    last: Option<PulseInfo>,
    face: Rc<Face>,
    /// There was something the agent had not read when that was looked at last.
    leaves_unsent: bool,
    /// The word on a restart that its agent is about to hear.
    coming: Option<String>,
    /// Esc was pressed once while the agent works.
    esc: Option<keys::Esc>,
    tick: Option<Task<()>>,
    pump: Option<Task<()>>,
    size: f32,
    output_scroll: gpui::ScrollHandle,
    /// What stands over the field.
    above: gpui::ScrollHandle,
    _typed: Subscription,
}

/// A card over the chat.
enum Card {
    /// Where a link or a file goes.
    Way(menus::Way),
    /// Who answers, and how.
    Picker(Box<picker::Picker>),
    /// How full the context is.
    Context,
    /// A long text that was pasted.
    Pasted(pasted::Sheet),
    /// The notes on a page.
    Notes(Box<page_notes::NotesSheet>),
}

impl EventEmitter<ChatEvent> for ChatView {}

impl Focusable for ChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.review_focus(cx).unwrap_or_else(|| self.composer.focus_handle(cx))
    }
}

impl ChatView {
    /// A chat with `agent` in `folder`, which is about to start; `first` is what it hears first.
    pub(crate) fn new(
        agent: &'static AgentDef,
        folder: PathBuf,
        first: Option<String>,
        size: f32,
        cx: &mut Context<Self>,
    ) -> ChatView {
        let composer = cx.new(|cx| {
            let mut area = TextArea::new(1, "", cx).wraps(cx).look(trunkr_ui::AreaLook::Chat);
            area.set_placeholder(format!("Message {}", agent.name).into(), cx);
            area.grows(12)
        });
        let typed = cx.subscribe(&composer, |this, _, _: &TextFieldEvent, cx| {
            // There is more to say: what Enter was to send waits for another one.
            this.sends = None;
            this.typed(cx)
        });
        cx.on_release(|this, cx| this.stills.clear(cx)).detach();
        crate::git_panel::follow_notes(cx, |this: &mut ChatView, cx| {
            this.count_notes(cx);
            cx.notify();
        });
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let this = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            // The bar and the way back to the end are drawn by the view.
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| {
                    this.scrolled_by_hand();
                    cx.notify();
                });
            });
        });
        ChatView {
            agent,
            kind: Agent::from_name(agent.id).unwrap_or(Agent::Program),
            talk: Talk::new(Box::new(Starting::default())),
            running: None,
            leaves: None,
            starts: Arc::default(),
            first,
            stood: None,
            choice: None,
            picks: picks::Picks::default(),
            offered: None,
            files: files::Files::of(folder.clone()),
            ground: Ground { folder: folder.clone(), checkout: None },
            accounts: None,
            moves: folder_move::past(cx).seen_from(&folder.to_string_lossy()),
            folder,
            composer,
            shots: Vec::new(),
            pasted: Vec::new(),
            sends: None,
            from_pages: Default::default(),
            along: 0,
            said: Vec::new(),
            recalled: None,
            brought: Vec::new(),
            popup: None,
            library: library::Library::default(),
            look: None,
            list,
            shown: Vec::new(),
            folds: HashMap::new(),
            place: None,
            tasks_open: false,
            tasks_before: false,
            todos_open: false,
            flows_open: HashSet::new(),
            pages: RefCell::default(),
            texts: Rc::default(),
            pick: None,
            dragging: false,
            ask: ask::AskState::default(),
            signing_in: None,
            shelf: pictures::Shelf::default(),
            stills: stills::Stills::default(),
            made: made::Made::default(),
            lit: None,
            came: 0,
            rail: rail::Rail::default(),
            card: None,
            viewer: None,
            over: cx.focus_handle(),
            about: None,
            pins: pins::Pins::default(),
            turns: turns::Turns::default(),
            away: end::Away::default(),
            over_turn: None,
            asked: None,
            body: Rc::default(),
            field_at: Rc::default(),
            chip_at: Rc::default(),
            chip: picker::Chip::default(),
            ring_at: Rc::default(),
            last: None,
            face: Rc::default(),
            leaves_unsent: false,
            coming: None,
            esc: None,
            tick: None,
            pump: None,
            size: 14.0 + (size - trunkr_core::zoom::DEFAULT_FONT_SIZE as f32),
            output_scroll: gpui::ScrollHandle::new(),
            above: gpui::ScrollHandle::new(),
            _typed: typed,
        }
    }

    pub(crate) fn chat(&self) -> &Chat {
        self.talk.chat()
    }

    pub(crate) fn agent(&self) -> &'static AgentDef {
        self.agent
    }

    pub(crate) fn face(&self) -> Rc<Face> {
        self.face.clone()
    }

    /// Its program ends, as another start takes its place; what was said, the draft and the queue
    /// stay. Two programs in one conversation would tear it apart.
    pub(crate) fn rest(&mut self, cx: &mut Context<Self>) {
        // A note being written goes with the others where its folder gets another name.
        self.keep_open_note(cx);
        if let Some(running) = self.running.take() {
            self.leaves = Some(running.gone());
        }
        (self.pump, self.last) = (None, None);
        // One that ended before it was up has not heard it: the next start says it.
        self.first = self.first.take().or_else(|| Some(self.talk.take_opening()?.text));
        self.talk.pause();
        self.ask = ask::AskState::default();
        self.lay_out();
        self.note_face(cx);
        cx.notify();
    }

    /// The program that had the conversation last, for the next one to wait for.
    pub(crate) fn leaves(&mut self) -> Option<trunkr_process::Gone> {
        self.leaves.take()
    }

    /// A start begins: any other still on its way is none any more.
    pub(crate) fn next_start(&self) -> Turn {
        let n = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
        Turn(self.starts.clone(), n)
    }

    /// The next start in `folder`, which `first` is said to once it is up.
    pub(crate) fn starts(&mut self, folder: PathBuf, first: Option<String>, cx: &App) {
        // What waits from before the folder was trusted stays.
        self.first = first.or(self.first.take());
        self.moves = folder_move::past(cx).seen_from(&folder.to_string_lossy());
        if self.folder != folder {
            self.files = files::Files::of(folder.clone());
            self.folder = folder;
        }
    }

    /// `text` is the first the agent hears, once it is up.
    pub(crate) fn hears_first(&mut self, text: String) {
        self.first = Some(text);
    }

    /// Another conversation comes here: what this one was to begin with is nothing for that.
    pub(crate) fn forgets_first(&mut self) {
        self.talk.take_opening();
        self.first = None;
    }

    /// It goes on after a restart, now or once it is up: `first` is what it hears, and behind that all
    /// goes out that waited. `since` when the turn ran that was cut off.
    pub(crate) fn comes_back(&mut self, first: Option<String>, since: u64, cx: &mut Context<Self>) {
        self.talk.come_back(first.map(Message::says), since, epoch_now_ms());
        self.changed(cx);
    }

    /// Whether its question is one of each start.
    pub(crate) fn asks_at_start(&self) -> bool {
        self.talk.asks_at_start()
    }

    /// It rests after all.
    pub(crate) fn stays(&mut self) {
        self.talk.stay();
    }

    #[cfg(test)]
    pub(crate) fn first_words(&self) -> Option<String> {
        self.first.clone()
    }

    pub(crate) fn stands_on(&mut self, ground: Ground, cx: &mut Context<Self>) {
        if self.ground != ground {
            self.ground = ground;
            self.count_notes(cx);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn accounts(&self) -> Option<Accounts> {
        self.accounts.clone()
    }

    pub(crate) fn has_accounts(&mut self, accounts: Option<Accounts>, cx: &mut Context<Self>) {
        let own = |a: &Option<Accounts>| a.as_ref().map(|a| a.own.clone());
        if own(&self.accounts) != own(&accounts) {
            cx.notify();
        }
        self.accounts = accounts;
    }

    /// Whether the agent may work in its folder is asked first: nothing runs before the yes.
    pub(crate) fn ask_trust(&mut self, cx: &mut Context<Self>) {
        let mut gate = Starting::over(self.chat().clone());
        gate.ask_trust(self.agent.name, &self.folder.to_string_lossy());
        self.talk.stand_in(Box::new(gate));
        self.asked = None;
        self.changed(cx);
    }

    /// What is asked of the pane where the chat cannot be read.
    fn note_face(&mut self, cx: &mut Context<Self>) {
        let draft = !self.has_no_draft(cx);
        self.face.runs.set(self.runs());
        self.face.outlives.set(self.outlives());
        self.face.rests.set(self.running.is_some() && !self.at_work());
        self.face.draft.set(draft);
        let unsent = draft || !self.talk.queue().is_empty();
        self.face.unsent.set(unsent);
        let left = unsent || self.talk.unread().next().is_some();
        if std::mem::replace(&mut self.leaves_unsent, left) || left {
            cx.emit(ChatEvent::Unsent);
        }
    }

    /// `engine` speaks for the agent from now on: what was chosen and what it is told first comes
    /// before all that waits.
    fn meets(&mut self, engine: Box<dyn Engine>) {
        self.talk.adopt(engine);
        self.stood = None;
        self.anew();
        if let Some(choice) = self.choice.take() {
            self.talk.begin_with(choice);
        }
        if let Some(text) = self.first.take() {
            self.talk.open_with(Message::says(text), epoch_now_ms());
        }
    }

    /// Its questions and its entries are counted anew.
    fn anew(&mut self) {
        self.asked = None;
        self.rail.down.anew();
        self.picks.anew();
        self.turns_anew();
        self.pages.borrow_mut().clear();
        self.folds.clear();
        self.pick = None;
    }

    /// The agent is up.
    pub(crate) fn started(&mut self, started: Started, cx: &mut Context<Self>) {
        let Started { engine, running, talk } = started;
        let engine = running.with(engine);
        self.listens(running, talk, cx);
        self.meets(engine);
        self.read_said();
        self.changed(cx);
    }

    /// The agent ran on while the app was closed, and `engine` stands where it does: nothing that it
    /// heard then is said again. `at`: when it said something last.
    pub(crate) fn ran_on(
        &mut self,
        engine: Box<dyn Engine>,
        running: Program,
        talk: Option<String>,
        at: u64,
        cx: &mut Context<Self>,
    ) {
        let ended = matches!(engine.chat().phase, Phase::Ended(_));
        self.listens(running, talk, cx);
        self.talk = Talk::ran_on(engine, at);
        self.stood = Some(at);
        self.anew();
        self.read_said();
        if ended {
            (self.running, self.pump) = (None, None);
        }
        self.changed(cx);
    }

    /// `running` is its program from now on, in the conversation `talk` if it goes on with one.
    fn listens(&mut self, mut running: Program, talk: Option<String>, cx: &mut Context<Self>) {
        let mut says = running.says();
        self.running = Some(running);
        self.shelf.clear();
        self.stills.clear(cx);
        self.made = made::Made::new(talk);
        self.pump = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = says.next().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Some(next) = says.waiting()
                {
                    batch.push(next);
                }
                let over = batch.iter().any(|said| matches!(said, Said::Ended { .. }));
                if this.update(cx, |this, cx| this.hears(batch, cx)).is_err() || over {
                    return;
                }
                cx.background_executor().timer(BEAT).await;
            }
        }));
    }

    /// It did not start: why.
    pub(crate) fn failed(&mut self, why: &str, cx: &mut Context<Self>) {
        self.talk.exited(why, epoch_now_ms());
        self.changed(cx);
    }

    fn hears(&mut self, batch: Vec<Said>, cx: &mut Context<Self>) {
        for said in batch {
            match said {
                Said::Line { n, at, text } => {
                    self.talk.engine.hears(n);
                    self.talk.receive(&text, at);
                }
                Said::Ended { at, why } => {
                    self.talk.exited(&why, at);
                    self.running = None;
                }
                Said::Did(_) => {}
            }
        }
        self.changed(cx);
    }

    /// Whether its agent is at something that the app's end would cut off.
    fn at_work(&self) -> bool {
        let chat = self.chat();
        let up = !matches!(chat.phase, Phase::Starting | Phase::Ended(_));
        up && !self.talk.begins()
            && (chat.phase == Phase::Working
                || !chat.asks.is_empty() && !self.talk.asks_at_start()
                || chat.tasks.iter().any(|task| task.status.runs())
                || self.talk.goes_on() && self.talk.goes_out() > 0)
    }

    /// Whether it runs on when the app ends. One that rests does not: the next start brings it back
    /// as it is.
    pub(crate) fn outlives(&self) -> bool {
        self.at_work() && self.running.as_ref().is_some_and(Program::outlives)
    }

    /// The app ends: its agent runs on without it, or ends too.
    pub(crate) fn quits(&mut self, cx: &mut Context<Self>) {
        if !self.outlives() {
            return self.rest(cx);
        }
        self.keep_open_note(cx);
        self.pump = None;
        if let Some(Program::Held(held)) = self.running.take() {
            held.let_go();
        }
    }

    /// Whether its program runs.
    pub(crate) fn runs(&self) -> bool {
        // Asked about its folder first, it does not run yet.
        let chat = self.chat();
        self.running.is_some() || chat.phase == Phase::Starting && chat.asks.is_empty()
    }

    /// Something of the conversation changed: what there is to write goes out, the rows follow, and
    /// whoever shows the pane's state hears it.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let done = self.talk.engine.take_done();
        if let Some((running, done)) = self.running.as_ref().zip(done) {
            running.does(done);
        }
        if self.place.as_deref().is_some_and(|id| self.chat().task(id).is_none()) {
            self.place = None;
        }
        if self.ask.follow(self.talk.chat()) {
            self.look_beyond(cx);
        }
        // Only what is new here: another chat of this agent may have something else in use.
        if !self.offered.as_ref().is_some_and(|offer| offer.is_of(self.talk.chat())) {
            self.offered = Offer::of(self.talk.chat());
            if let Some(offer) = &self.offered {
                offers::learn(self.agent.id, offer, cx);
            }
        }
        self.away.changed(epoch_now_ms());
        let folder = crate::config::data_dir(cx);
        self.pins.follow(self.talk.chat().session.as_deref(), folder.as_deref());
        self.note_pages(cx);
        self.lay_out();
        self.follow_turns(cx);
        let info = trunkr_chat::status::pulse(self.chat(), self.kind);
        if self.last.as_ref() != Some(&info) {
            self.last = Some(info.clone());
            cx.emit(ChatEvent::Status(Box::new(info)));
        }
        self.note_face(cx);
        self.note_picks(cx);
        self.keep_time(cx);
        cx.notify();
    }

    /// A picture is there now: the rows with pictures are measured again.
    fn pictures_came(&mut self, cx: &mut Context<Self>) {
        self.came += 1;
        self.lay_out();
        cx.notify();
    }

    /// A clock shows while something runs.
    fn keep_time(&mut self, cx: &mut Context<Self>) {
        let chat = self.chat();
        let runs = chat.working()
            || chat.tasks.iter().any(|t| t.status.runs())
            || chat.limit.as_ref().is_some_and(|l| l.until.is_some())
            || self.talk.waits_for_models();
        if !runs {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let beat = |this: &mut Self, cx: &mut Context<Self>| {
                        this.read_output(cx);
                        if this.talk.tick(epoch_now_ms()) {
                            this.changed(cx);
                        }
                        cx.notify();
                    };
                    if this.update(cx, beat).is_err() {
                        return;
                    }
                }
            }));
        }
    }

    /// Asks for what the command on the page has written.
    fn read_output(&mut self, cx: &mut Context<Self>) {
        self.follow_step(cx);
        let Some(id) = self.place.clone() else { return };
        if self.chat().task(&id).is_some_and(|t| t.kind == trunkr_chat::model::TaskKind::Command) {
            self.talk.engine.set_now(epoch_now_ms());
            self.talk.engine.read_task(&id);
            self.changed(cx);
        }
    }

    fn folds(&mut self) -> &mut Folds {
        self.folds.entry(self.place.clone()).or_default()
    }

    /// Brings the list up to the rows as they are now: only what changed is measured again, so what
    /// the user reads stays where it is.
    fn lay_out(&mut self) {
        let empty = Folds::default();
        let folds = self.folds.get(&self.place).unwrap_or(&empty);
        let chat = self.talk.chat();
        let main = self.place.is_none();
        let Some(thread) = chat.thread_of(self.place.as_deref()) else { return };
        let mut all = rows::rows(thread, folds, main);
        self.with_marks(&mut all);
        if main && self.has_line_to_come() {
            all.push(back::ROW);
        }
        let now: Vec<(Row, u64)> = all
            .into_iter()
            .map(|row| {
                let came = self.came + self.stills.came(&row);
                let mark = entry::weight(chat, thread, folds, &row, came);
                (row, mark)
            })
            .collect();
        let was = &self.shown;
        let same = |a: &(Row, u64), b: &(Row, u64)| a.0.key() == b.0.key();
        let head = was.iter().zip(&now).take_while(|(a, b)| same(a, b)).count();
        let most = was.len().min(now.len()) - head;
        let tail = was.iter().rev().zip(now.iter().rev()).take(most);
        let tail = tail.take_while(|(a, b)| same(a, b)).count();
        let (old, new) = (head..was.len() - tail, now.len() - tail - head);
        for (i, (a, b)) in was[..head].iter().zip(&now).enumerate() {
            if a != b {
                self.list.remeasure_items(i..i + 1);
            }
        }
        let (from, to) = (was.len() - tail, now.len() - tail);
        for i in 0..tail {
            if was[from + i] != now[to + i] {
                self.list.remeasure_items(from + i..from + i + 1);
            }
        }
        if !old.is_empty() || new > 0 {
            self.list.splice(old, new);
        }
        self.shown = now;
    }

    /// Shows the page of `place` (`None`: the conversation itself).
    fn go_to(&mut self, place: Option<String>, cx: &mut Context<Self>) {
        self.place = place;
        self.rail.down = down::Down::default();
        self.pick = None;
        self.tasks_open = false;
        self.shown.clear();
        self.list.reset(0);
        self.lay_out();
        self.output_scroll.scroll_to_bottom();
        self.read_output(cx);
        self.go_to_end(cx);
    }

    fn go_to_end(&mut self, cx: &mut Context<Self>) {
        self.scrolled_by_hand();
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    /// `path`, which the conversation names, as it is called now.
    fn by_now(&self, path: &str) -> String {
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        self.moves.printed(path, &home.to_string_lossy()).unwrap_or_else(|| path.to_owned())
    }

    fn data_by_now(&self, data: &Data) -> Data {
        match data {
            Data::File(path) => Data::File(self.by_now(path)),
            other => other.clone(),
        }
    }

    fn open_file(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        let path = self.by_now(&path);
        cx.emit(ChatEvent::Asks(ChatAsks::Open { path, line }));
    }

    // ---- what the workspace asks of it ---------------------------------------------------------

    /// `text` into the message field, on a line of its own under what is there.
    pub(crate) fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.composer.update(cx, |area, cx| {
            let was = area.text(cx).to_string();
            let sep = if was.trim().is_empty() { "" } else { "\n" };
            area.replace_text(&format!("{was}{sep}{text}"), cx);
        });
    }

    /// Whether a text that is not the user's own would be read at once.
    pub(crate) fn is_free(&self) -> bool {
        self.talk.free()
    }

    /// Whether a key typed now is for the composer, with nothing open over the chat that takes it.
    pub(crate) fn keys_at_agent(&self, window: &Window, cx: &App) -> bool {
        let open = self.card.is_some()
            || self.viewer.is_some()
            || self.popup.is_some()
            || self.pick.is_some()
            || self.rail.reel.open;
        !open && self.at_composer(window, cx)
    }

    /// Whether messages wait here for the agent, which gets them once it takes any.
    pub(crate) fn has_queue(&self) -> bool {
        !self.talk.queue().is_empty()
    }

    /// Whether what waits here goes out by itself: what was kept over a restart does not.
    pub(crate) fn queue_goes_on(&self) -> bool {
        self.talk.goes_on()
    }

    /// Sends `text` as a message that is not typed here; it waits its turn while the agent works.
    /// `false`: nobody is there to get it.
    pub(crate) fn tell(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if matches!(self.chat().phase, Phase::Ended(_)) {
            return false;
        }
        self.talk.wait(Message::says(text), epoch_now_ms());
        self.changed(cx);
        true
    }

    /// The last `lines` lines of the conversation as plain text.
    pub(crate) fn tail(&self, lines: usize) -> String {
        rows::tail(self.chat(), lines)
    }

    pub(crate) fn set_model(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.chat().models.iter().any(|model| model.id == id) {
            self.keep_pick(|picks| picks.model = Some(id.to_owned()), cx);
        }
        self.talk.engine.set_now(epoch_now_ms());
        self.talk.engine.set_model(id);
        self.changed(cx);
    }

    /// As large as the terminals' text (`size`), a step up for reading.
    pub(crate) fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.size = 14.0 + (size - trunkr_core::zoom::DEFAULT_FONT_SIZE as f32);
        self.list.remeasure();
        self.size_review(cx);
        cx.notify();
    }

    /// Files dropped on the pane go along with the next message.
    pub(crate) fn drop_files(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(paths.to_vec(), window, cx);
    }

    // ---- selection and find --------------------------------------------------------------------

    fn place_of(&self, (at, byte): &(At, usize)) -> Option<(usize, usize, usize)> {
        let index = self.shown.iter().position(|(row, _)| row.key() == at.0)?;
        Some((index, at.1, *byte))
    }

    fn span(&self) -> Option<Span> {
        let pick = self.pick.as_ref()?;
        let (a, b) = (self.place_of(&pick.from)?, self.place_of(&pick.to)?);
        (a != b).then(|| if a < b { (a, b) } else { (b, a) })
    }

    /// Whether `at` lies on the text chosen.
    fn in_pick(&self, at: gpui::Point<Pixels>) -> bool {
        let hit = self.texts.borrow().hit(at, false).and_then(|hit| self.place_of(&hit));
        self.span().zip(hit).is_some_and(|((from, to), hit)| from <= hit && hit <= to)
    }

    /// The text chosen in it.
    pub(crate) fn picked(&self) -> Option<String> {
        let (from, to) = self.span()?;
        let texts = self.texts.borrow();
        let mut parts: Vec<(usize, usize, At)> = texts
            .places()
            .filter_map(|at| self.place_of(&(*at, 0)).map(|(row, part, _)| (row, part, *at)))
            .filter(|(row, part, _)| {
                (from.0, from.1) <= (*row, *part) && (*row, *part) <= (to.0, to.1)
            })
            .collect();
        parts.sort_unstable_by_key(|(row, part, _)| (*row, *part));
        let cut = |(row, part, at): &(usize, usize, At)| {
            let text = texts.text(at)?;
            let start = if (*row, *part) == (from.0, from.1) { from.2 } else { 0 };
            let end = if (*row, *part) == (to.0, to.1) { to.2 } else { text.len() };
            text.get(start..end.min(text.len())).map(str::to_owned)
        };
        let text = parts.iter().filter_map(cut).collect::<Vec<_>>().join("\n");
        (!text.is_empty()).then_some(text)
    }

    fn press(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hit = self.texts.borrow().hit(e.position, false);
        self.texts.borrow_mut().forget();
        self.dragging = hit.is_some();
        self.pick = hit.map(|at| Pick { from: at, to: at });
        self.leave_page(cx);
        cx.notify();
    }

    fn drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let view = self.list.viewport_bounds();
        // At an edge the text goes on under the pointer.
        if e.position.y < view.top() + px(24.0) {
            self.list.scroll_by(px(-24.0));
        } else if e.position.y > view.bottom() - px(24.0) {
            self.list.scroll_by(px(24.0));
        }
        let hit = self.texts.borrow().hit(e.position, true);
        if let Some((pick, at)) = self.pick.as_mut().zip(hit)
            && pick.to != at
        {
            pick.to = at;
            cx.notify();
        }
    }

    fn copy(&mut self, _: &text::Copy, _: &mut Window, cx: &mut Context<Self>) {
        let own = !self.composer.read(cx).input().read(cx).selection().is_empty()
            || matches!(self.card, Some(Card::Pasted(_) | Card::Notes(_)))
            || self.reviews(cx);
        if let Some(text) = self.picked().filter(|_| !own) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(ChatEvent::Copied);
            cx.stop_propagation();
        }
    }

    /// Opens what entry `id` is folded into and brings it into view. Which row it is.
    fn reveal(&mut self, id: u64) -> Option<usize> {
        let place = self.place.clone();
        let turn = self.chat().thread_of(place.as_deref())?.entry(id)?.turn;
        let row_of = |this: &Self| {
            this.shown.iter().position(|(row, _)| match row {
                Row::User(e) | Row::Text(e) | Row::Notice(e) | Row::Compacted(e) => *e == id,
                Row::Back(e) => *e == id,
                Row::Step { id: e, .. } => *e == id,
                _ => false,
            })
        };
        if row_of(self).is_none() {
            self.folds().turns.insert(turn, true);
            self.lay_out();
        }
        if row_of(self).is_none() {
            let run = self.shown.iter().find_map(|(row, _)| match row {
                Row::Run { first, last, .. } if (*first..=*last).contains(&id) => Some(*first),
                _ => None,
            });
            if let Some(first) = run {
                self.folds().open.insert(first);
                self.lay_out();
            }
        }
        let index = row_of(self)?;
        self.list.pause_following_tail();
        self.list.scroll_to(gpui::ListOffset { item_ix: index, offset_in_item: px(0.0) });
        Some(index)
    }

    /// The user's own prompt before the first row in view, or after it.
    fn jump(&mut self, back: bool, cx: &mut Context<Self>) {
        self.scrolled_by_hand();
        let top = self.list.logical_scroll_top().item_ix;
        let thread = self.chat().thread_of(self.place.as_deref());
        let mine = |(i, (row, _)): (usize, &(Row, u64))| {
            let Row::User(id) = row else { return None };
            let command = thread.and_then(|t| t.entry(*id)).is_some_and(|e| is_command(&e.kind));
            (!command).then_some(i)
        };
        let mut all = self.shown.iter().enumerate().filter_map(mine);
        let to = match back {
            true => all.rfind(|i| *i < top),
            false => all.find(|i| *i > top),
        };
        match to {
            Some(index) => {
                self.list.pause_following_tail();
                self.list.scroll_to(gpui::ListOffset { item_ix: index, offset_in_item: px(0.0) });
                cx.notify();
            }
            None if !back => self.glide_to_end(cx),
            None => {}
        }
    }

    // ---- answers and stops ---------------------------------------------------------------------

    pub(crate) fn answer(
        &mut self,
        number: u64,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let elsewhere = self.answers_elsewhere();
        self.talk.answer(number, answer, epoch_now_ms());
        if self.talk.engine.agreed() {
            cx.emit(ChatEvent::Asks(ChatAsks::Trusted));
        }
        cx.emit(ChatEvent::Typed);
        if !elsewhere {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        self.changed(cx);
    }

    /// The process of its agent, while that runs.
    pub(crate) fn process(&self) -> Option<u32> {
        self.running.as_ref().map(Program::pid)
    }

    /// The whole command its agent runs right now.
    pub(crate) fn command(&self) -> Option<&str> {
        trunkr_chat::status::command(self.chat())
    }

    /// Stops its turn.
    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        self.esc = None;
        if self.chat().working() {
            cx.emit(ChatEvent::Typed);
            self.talk.interrupt(epoch_now_ms());
            self.changed(cx);
        }
    }

    fn stop_task(&mut self, id: &str, cx: &mut Context<Self>) {
        self.talk.engine.set_now(epoch_now_ms());
        self.talk.engine.stop_task(id);
        self.changed(cx);
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// The Markdown of entry `id`, parsed once for each length it had.
    fn page(&self, id: u64, text: &str) -> Rc<Vec<Block>> {
        let mut pages = self.pages.borrow_mut();
        if pages.len() > 600 {
            pages.clear();
        }
        let slot =
            pages.entry((self.place.clone(), id)).or_insert_with(|| (usize::MAX, Rc::default()));
        if slot.0 != text.len() {
            *slot = (text.len(), Rc::new(trunkr_chat::text::parse(text)));
        }
        slot.1.clone()
    }

    /// How wide a row is. Never asked of the list, which is at work on it while it is drawn.
    fn row_room(&self) -> f32 {
        let room = f32::from(self.body.get().size.width - px(2.0 * tokens::SPACE_LG));
        room.clamp(120.0, COLUMN)
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((row, _)) = self.shown.get(index).cloned() else {
            return div().into_any_element();
        };
        let t = *chrome(cx);
        let turn = self.turn_of(&row);
        let room = self.row_room();
        let paper = Paper {
            t: &t,
            size: self.size,
            view: cx.weak_entity(),
            texts: self.texts.clone(),
            row: row.key(),
            index,
            span: self.span(),
            find: self.looks_for(cx).map(|words| (words.into(), FoundLook::of(cx))),
            part: Cell::new(0),
            whole: false,
            pictures: self.named_pictures(&row, cx),
            stills: self.stills_of(&row, room, window, cx),
            room,
            about: self.about.clone(),
            of_file: false,
            moved: None,
            stretch: None,
        };
        let body = self.render_row(&row, &paper, cx);
        let light = self.light_of(&row, &t, cx);
        let key = row.key();
        let above = if index == 0 { tokens::SPACE_LG } else { entry::gap(&row) };
        let below = if index + 1 == self.shown.len() { tokens::SPACE_LG } else { 0.0 };
        div()
            .id((gpui::ElementId::from(("chat-row", key.1)), format!("{}", key.0)))
            .w_full()
            .flex()
            .justify_center()
            .pt(px(above))
            .pb(px(below))
            .px(px(tokens::SPACE_LG))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                // The next row says so itself; leaving the last one leaves the turn.
                let now =
                    if *over { turn } else { this.over_turn.filter(|now| Some(*now) != turn) };
                if this.over_turn != now {
                    this.over_turn = now;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(px(COLUMN))
                    .min_w(px(0.0))
                    .children(light)
                    .child(body),
            )
            .into_any_element()
    }

    /// The turn a row belongs to.
    fn turn_of(&self, row: &Row) -> Option<u64> {
        let id = match row {
            Row::Bar { turn, .. } | Row::End { turn, .. } => return Some(*turn),
            Row::User(id) | Row::Text(id) | Row::Notice(id) | Row::Compacted(id) => id,
            Row::Back(id) => id,
            Row::Step { id, .. } | Row::Run { first: id, .. } => id,
            _ => return None,
        };
        self.chat().thread_of(self.place.as_deref())?.entry(*id).map(|e| e.turn)
    }

    fn render_body(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let area = div().id("chat-body").relative().flex_1().min_h(px(0.0)).w_full();
        if let Some(task) = self.place.as_deref().and_then(|id| self.chat().task(id))
            && task.kind == trunkr_chat::model::TaskKind::Command
        {
            return area.child(self.render_output(t, cx)).into_any_element();
        }
        if self.shown.is_empty() {
            return area.child(self.render_empty(t, cx)).into_any_element();
        }
        // It may scroll the list, which is laid out after.
        let rail = self.render_rail(t, window, cx);
        let down = self.render_down(t, window, cx);
        let list = list(self.list.clone(), cx.processor(Self::row)).size_full();
        area.on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .cursor_text()
            .child(div().size_full().opacity(self.dip()).child(list))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_press))
            .child(rail)
            .children(down)
            .into_any_element()
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        self.texts.borrow_mut().begin();
        self.shelf.places.clear();
        self.move_pages(window, cx);
        self.stills.begin_frame();
        self.keep_place();
        if std::mem::take(&mut self.stills.moved) {
            window.request_animation_frame();
        }
        // A question comes first: nothing may lie over it.
        let asked = self.chat().asks.iter().map(|ask| ask.number).max();
        if asked > self.asked {
            self.close_card(window, cx);
            self.chip.leaves = None;
            self.close_viewer(window, cx);
            self.close_review(cx);
            self.close_rail(window, cx);
            (self.tasks_open, self.todos_open) = (false, false);
            self.above.set_offset(gpui::Point::default());
        }
        self.takes_keys_back(window, cx);
        if self.rail_in_the_way(cx) {
            self.close_rail(window, cx);
        }
        self.asked = asked.max(self.asked);
        let last = self.chat().thread.entries().last().map(|e| e.id);
        if self.away.looked(last, epoch_now_ms()) {
            self.lay_out();
        }
        let menu =
            trunkr_ui::OverlayHost::for_window(window, cx).is_some_and(|h| h.read(cx).menu_open());
        if !menu {
            self.about = None;
        }
        let head = self.render_head(&t, cx);
        let body = self.render_body(&t, window, cx);
        let dock = self.render_dock(window, &t, cx);
        let viewer = self.render_viewer(&t, cx);
        let review = self.render_review();
        let picker = self.render_picker(window, &t, cx);
        let card = match &self.card {
            Some(Card::Way(way)) => Some(self.render_way(way, &t, cx)),
            Some(Card::Context) => Some(self.render_context(&t, cx)),
            Some(Card::Pasted(sheet)) => Some(self.render_sheet(sheet, &t, cx)),
            Some(Card::Notes(sheet)) => Some(self.render_notes_sheet(sheet, &t, cx)),
            Some(Card::Picker(_)) | None => picker,
        };
        let (area, this) = (self.body.clone(), cx.entity());
        let look = move |now: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            // Drawn in another width than last time, the rows may be laid out otherwise.
            if area.replace(now).size.width != now.size.width {
                window.on_next_frame(move |_, cx| {
                    this.update(cx, |this, cx| {
                        // Also those just above what shows, which only this frame would measure.
                        this.list.remeasure_items(0..this.shown.len());
                        this.stills.moved = true;
                        cx.notify();
                    });
                });
            }
        };
        div()
            .id("chat")
            .key_context("Chat")
            .debug_selector(|| "chat".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            // The pane cuts nothing off at its round corners.
            .rounded_b(trunkr_ui::inner_rpx(tokens::RADIUS_MD))
            .text_color(hsla(t.text))
            .text_size(px(self.size))
            .line_height(relative(1.55))
            .font_family(ui_font())
            .capture_action(cx.listener(Self::copy))
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(Self::up))
            .capture_action(cx.listener(Self::down))
            .capture_action(cx.listener(Self::harder))
            .capture_action(cx.listener(Self::easier))
            .capture_action(cx.listener(Self::paste))
            .capture_action(cx.listener(Self::page_menu_key))
            .capture_action(cx.listener(|this, _: &text::Backspace, window, cx| {
                this.rail_takes("backspace", window, cx)
            }))
            .capture_action(cx.listener(|this, _: &text::End, window, cx| this.end_key(window, cx)))
            .capture_action(cx.listener(|this, _: &text::PageUp, window, cx| {
                this.rail_takes("pageup", window, cx);
                this.pages("pageup", window, cx);
            }))
            .capture_action(cx.listener(|this, _: &text::PageDown, window, cx| {
                this.rail_takes("pagedown", window, cx);
                this.pages("pagedown", window, cx);
            }))
            .capture_key_down(cx.listener(Self::key))
            .children(head)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    // Its own box over all of it: a share of a height that is itself a share grows with
                    // what is in it, and pushes the field out of the pane.
                    .child(div().absolute().inset_0().flex().flex_col().child(body).child(dock))
                    .child(canvas(look, |_, _, _, _| {}).absolute().inset_0())
                    .children(review)
                    .children(viewer),
            )
            .children(card)
    }
}
