//! A chat with a coding agent in place of its terminal: the agent runs without a screen of its
//! own, over its pipes, and what it says shows as messages, folded work, changed lines, questions
//! and the subagents and commands that run beside it. The rules of a conversation are
//! `trunkr_chat`'s; here are the process, the keys and the drawing. The pane around it, its account,
//! its name and its state stay the workspace's ([`crate::workspace`]'s `chat`).
//!
//! What an agent says is data: shown, bounded, never run. A question of its is answered by a click
//! of the user's alone.

mod ask;
mod composer;
mod entry;
mod files;
pub(crate) mod rich;
mod tasks;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FollowMode, InteractiveElement, IntoElement, ListAlignment, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Render, SharedString, Styled, Subscription,
    Task, Window, canvas, div, list, point, px, relative,
};
use trunkr_chat::engine::{Engine, Message, Starting};
use trunkr_chat::model::{Answer, Chat, Kind, Phase};
use trunkr_chat::rows::{self, Folds, Row};
use trunkr_chat::talk::Talk;
use trunkr_chat::text::Block;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::zoom::ZoomIntent;
use trunkr_process::{Io, Running};
use trunkr_pulse::{Agent, PulseInfo};
use trunkr_ui::text_input_actions as text;

use crate::pane::Face;
use trunkr_ui::{TextArea, TextFieldEvent, chrome, hsla, ui_font};

use rich::{At, Paper, Span, Texts};

/// The most a line of the conversation is wide: longer ones are hard to read.
const COLUMN: f32 = 780.0;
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
    OpenFile {
        path: String,
        line: Option<u32>,
    },
    /// Start it again, with its conversation.
    Restart,
    /// Go on with the same conversation in a terminal.
    AsTerminal,
    /// The user trusts the folder it was asked about before the start.
    Trusted,
    Zoom(ZoomIntent),
    /// Something went to the clipboard.
    Copied,
}

/// What a start brings: the agent's side of the conversation with what was said before, and its
/// program.
pub(crate) struct Started {
    pub engine: Box<dyn Engine>,
    pub running: Running,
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
    running: Option<Running>,
    /// Its last program, which may not have ended yet.
    leaves: Option<trunkr_process::Gone>,
    /// How often it was started: only the last one counts.
    starts: Arc<AtomicU64>,
    /// What it is told first.
    first: Option<String>,
    /// The folder it works in.
    folder: PathBuf,
    composer: Entity<TextArea>,
    shots: Vec<composer::Shot>,
    /// The messages sent from here, for Up in the empty field; how far back it is.
    said: Vec<String>,
    recalled: Option<usize>,
    popup: Option<composer::Popup>,
    files: files::Files,
    list: ListState,
    shown: Vec<(Row, u64)>,
    folds: HashMap<Option<String>, Folds>,
    /// The subagent or command whose own page shows.
    place: Option<String>,
    tasks_open: bool,
    todos_open: bool,
    pages: RefCell<Pages>,
    texts: Rc<RefCell<Texts>>,
    pick: Option<Pick>,
    dragging: bool,
    /// Where on the bar's thumb the pointer holds it.
    held: Rc<Cell<f32>>,
    ask: ask::AskState,
    find: Option<Find>,
    /// The last word about its state.
    last: Option<PulseInfo>,
    face: Rc<Face>,
    tick: Option<Task<()>>,
    pump: Option<Task<()>>,
    size: f32,
    output_scroll: gpui::ScrollHandle,
    _typed: Subscription,
}

/// The words looked for in the conversation.
struct Find {
    field: Entity<trunkr_ui::TextField>,
    hits: Vec<u64>,
    at: usize,
    _sub: Subscription,
}

impl EventEmitter<ChatEvent> for ChatView {}

impl Focusable for ChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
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
        let typed = cx.subscribe(&composer, |this, _, _: &TextFieldEvent, cx| this.typed(cx));
        let list = ListState::new(0, ListAlignment::Top, px(600.0));
        list.set_follow_mode(FollowMode::Tail);
        let this = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            // The bar and the way back to the end are drawn by the view.
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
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
            files: files::Files::of(folder.clone()),
            folder,
            composer,
            shots: Vec::new(),
            said: Vec::new(),
            recalled: None,
            popup: None,
            list,
            shown: Vec::new(),
            folds: HashMap::new(),
            place: None,
            tasks_open: false,
            todos_open: false,
            pages: RefCell::default(),
            texts: Rc::default(),
            pick: None,
            dragging: false,
            held: Rc::default(),
            ask: ask::AskState::default(),
            find: None,
            last: None,
            face: Rc::default(),
            tick: None,
            pump: None,
            size: 14.0 + (size - trunkr_core::zoom::DEFAULT_FONT_SIZE as f32),
            output_scroll: gpui::ScrollHandle::new(),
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
        if let Some(running) = self.running.take() {
            self.leaves = Some(running.gone());
        }
        (self.pump, self.last) = (None, None);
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
    pub(crate) fn starts(&mut self, folder: PathBuf, first: Option<String>) {
        self.first = first;
        if self.folder != folder {
            self.files = files::Files::of(folder.clone());
            self.folder = folder;
        }
    }

    /// Whether the agent may work in its folder is asked first: nothing runs before the yes.
    pub(crate) fn ask_trust(&mut self, cx: &mut Context<Self>) {
        let mut gate = Starting::over(self.chat().clone());
        gate.ask_trust(self.agent.name, &self.folder.to_string_lossy());
        self.talk.adopt(Box::new(gate));
        self.changed(cx);
    }

    /// What is asked of the pane where the chat cannot be read.
    fn note_face(&self, cx: &App) {
        let draft = !self.composer.read(cx).text(cx).trim().is_empty() || !self.shots.is_empty();
        self.face.runs.set(self.runs());
        self.face.draft.set(draft);
        self.face.unsent.set(draft || !self.talk.queue().is_empty());
    }

    /// The agent is up.
    pub(crate) fn started(&mut self, started: Started, cx: &mut Context<Self>) {
        let events = started.running.events.clone();
        self.running = Some(started.running);
        self.talk.adopt(started.engine);
        self.said = self
            .chat()
            .thread
            .entries()
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        if let Some(text) = self.first.take() {
            self.talk.open_with(Message { text, images: Vec::new() }, epoch_now_ms());
        }
        self.pump = Some(cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(next) = events.try_recv()
                {
                    batch.push(next);
                }
                let over = batch.iter().any(|io| matches!(io, Io::Exited(_)));
                if this.update(cx, |this, cx| this.hears(batch, cx)).is_err() || over {
                    return;
                }
                cx.background_executor().timer(BEAT).await;
            }
        }));
        self.changed(cx);
    }

    /// It did not start: why.
    pub(crate) fn failed(&mut self, why: &str, cx: &mut Context<Self>) {
        self.talk.exited(why, epoch_now_ms());
        self.changed(cx);
    }

    fn hears(&mut self, batch: Vec<Io>, cx: &mut Context<Self>) {
        let now = epoch_now_ms();
        for io in batch {
            match io {
                Io::Line(line) => self.talk.receive(&line, now),
                Io::Exited(why) => {
                    self.talk.exited(&why, now);
                    self.running = None;
                }
            }
        }
        self.changed(cx);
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
        let out = self.talk.engine.take_out();
        if let Some(running) = &self.running {
            out.into_iter().for_each(|line| running.send(line));
        }
        if self.place.as_deref().is_some_and(|id| self.chat().task(id).is_none()) {
            self.place = None;
        }
        self.ask.follow(self.talk.chat());
        self.lay_out();
        let info = trunkr_chat::status::pulse(self.chat(), self.kind);
        if self.last.as_ref() != Some(&info) {
            self.last = Some(info.clone());
            cx.emit(ChatEvent::Status(Box::new(info)));
        }
        self.note_face(cx);
        self.keep_time(cx);
        cx.notify();
    }

    /// A clock shows while something runs.
    fn keep_time(&mut self, cx: &mut Context<Self>) {
        let chat = self.chat();
        let runs = chat.working()
            || chat.tasks.iter().any(|t| t.status.runs())
            || chat.limit.as_ref().is_some_and(|l| l.until.is_some());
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
        let now: Vec<(Row, u64)> = rows::rows(thread, folds, main)
            .into_iter()
            .map(|row| {
                let mark = entry::weight(chat, thread, folds, &row);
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
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    fn open_file(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        cx.emit(ChatEvent::OpenFile { path, line });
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

    /// Sends `text` as a message that is not typed here; it waits its turn while the agent works.
    /// `false`: nobody is there to get it.
    pub(crate) fn tell(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if matches!(self.chat().phase, Phase::Ended(_)) {
            return false;
        }
        let message = Message { text: text.to_owned(), images: Vec::new() };
        self.talk.wait(message, epoch_now_ms());
        self.changed(cx);
        true
    }

    /// The last `lines` lines of the conversation as plain text.
    pub(crate) fn tail(&self, lines: usize) -> String {
        rows::tail(self.chat(), lines)
    }

    pub(crate) fn set_model(&mut self, id: &str, cx: &mut Context<Self>) {
        self.talk.engine.set_now(epoch_now_ms());
        self.talk.engine.set_model(id);
        self.changed(cx);
    }

    /// As large as the terminals' text (`size`), a step up for reading.
    pub(crate) fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.size = 14.0 + (size - trunkr_core::zoom::DEFAULT_FONT_SIZE as f32);
        self.list.remeasure();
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
        let own = !self.composer.read(cx).input().read(cx).selection().is_empty();
        if let Some(text) = self.picked().filter(|_| !own) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(ChatEvent::Copied);
            cx.stop_propagation();
        }
    }

    /// The bar that looks for words in the conversation.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let field = cx.new(|cx| {
                let options = trunkr_ui::TextFieldOptions {
                    placeholder: "Find in chat".into(),
                    ..Default::default()
                };
                trunkr_ui::TextField::new(options, cx)
            });
            let sub = cx.subscribe(&field, |this, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => this.look_for(cx),
                TextFieldEvent::Submit => this.step_find(true, cx),
            });
            self.find = Some(Find { field, hits: Vec::new(), at: 0, _sub: sub });
        }
        if let Some(find) = &self.find {
            window.focus(&find.field.focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(crate) fn drop_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            cx.notify();
        }
    }

    fn look_for(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let words = find.field.read(cx).text(cx).to_string();
        let hits = self
            .chat()
            .thread_of(self.place.as_deref())
            .map(|thread| rows::matches(thread, &words))
            .unwrap_or_default();
        if let Some(find) = &mut self.find {
            find.at = hits.len().saturating_sub(1);
            find.hits = hits;
        }
        self.show_hit(cx);
    }

    /// The next hit above (Enter), as one reads back in a chat, or below.
    fn step_find(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|f| !f.hits.is_empty()) else { return };
        let n = find.hits.len();
        find.at = if up { (find.at + n - 1) % n } else { (find.at + 1) % n };
        self.show_hit(cx);
    }

    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let hit = self.find.as_ref().and_then(|f| f.hits.get(f.at).copied());
        if let Some(id) = hit {
            self.reveal(id);
        }
        cx.notify();
    }

    /// Opens what entry `id` is folded into and brings it into view.
    fn reveal(&mut self, id: u64) {
        let place = self.place.clone();
        let Some(turn) =
            self.chat().thread_of(place.as_deref()).and_then(|t| t.entry(id)).map(|e| e.turn)
        else {
            return;
        };
        let row_of = |this: &Self| {
            this.shown.iter().position(|(row, _)| match row {
                Row::User(e) | Row::Text(e) | Row::Notice(e) | Row::Compacted(e) => *e == id,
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
        if let Some(index) = row_of(self) {
            self.list.pause_following_tail();
            self.list.scroll_to(gpui::ListOffset {
                item_ix: index.saturating_sub(1),
                offset_in_item: px(0.0),
            });
        }
    }

    /// The user's own message before the first row in view, or after it.
    fn jump(&mut self, back: bool, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let mine = |(i, (row, _)): (usize, &(Row, u64))| matches!(row, Row::User(_)).then_some(i);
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
            None if !back => self.go_to_end(cx),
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
        self.talk.answer(number, answer, epoch_now_ms());
        if self.talk.engine.agreed() {
            cx.emit(ChatEvent::Trusted);
        }
        cx.emit(ChatEvent::Typed);
        window.focus(&self.composer.focus_handle(cx), cx);
        self.changed(cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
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

    fn row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((row, _)) = self.shown.get(index).cloned() else {
            return div().into_any_element();
        };
        let t = *chrome(cx);
        let find = self.find.as_ref().map(|f| f.field.read(cx).text(cx).to_lowercase());
        let paper = Paper {
            t: &t,
            size: self.size,
            view: cx.weak_entity(),
            texts: self.texts.clone(),
            row: row.key(),
            index,
            span: self.span(),
            find: find.filter(|f| !f.trim().is_empty()).map(SharedString::from),
            part: Cell::new(0),
            whole: false,
        };
        let body = self.render_row(&row, &paper, cx);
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
            .child(div().w_full().max_w(px(COLUMN)).min_w(px(0.0)).child(body))
            .into_any_element()
    }

    /// The bar beside the list.
    fn bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let state = self.list.clone();
        let view = state.viewport_bounds();
        let (high, max) =
            (f32::from(view.size.height), f32::from(state.max_offset_for_scrollbar().y));
        if max < 1.0 || high < 1.0 {
            return None;
        }
        let offset = -f32::from(state.scroll_px_offset_for_scrollbar().y);
        let (top, length) = trunkr_ui::thumb_metrics(high, high + max, offset.clamp(0.0, max));
        let grab = state.clone();
        let this = cx.weak_entity();
        let (from, held) = (self.held.clone(), self.held.clone());
        // Moves are the window's while the thumb is held: the pointer may leave the narrow bar.
        let moves = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let (state, this) = (grab.clone(), this.clone());
                window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                    if !state.is_scrollbar_dragging() {
                        return;
                    }
                    if e.pressed_button != Some(MouseButton::Left) {
                        state.scrollbar_drag_ended();
                        return;
                    }
                    let y = f32::from(e.position.y - view.top()) - held.get();
                    let to = trunkr_ui::offset_for_thumb(y, high, high + max).clamp(0.0, max);
                    state.set_offset_from_scrollbar(point(px(0.0), px(-to)));
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
            },
        );
        let pressed = state;
        Some(
            div()
                .id("chat-bar")
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(trunkr_ui::GUTTER))
                .child(moves)
                .child(
                    div()
                        .id("chat-thumb")
                        .group("chat-thumb")
                        .absolute()
                        .top(px(top))
                        .h(px(length))
                        .w_full()
                        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                            from.set(f32::from(e.position.y - view.top()) - top);
                            pressed.pause_following_tail();
                            pressed.scrollbar_drag_started();
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .absolute()
                                .top(px(2.0))
                                .bottom(px(2.0))
                                .left(px(3.0))
                                .right(px(3.0))
                                .rounded(trunkr_ui::rpx(3.0))
                                .bg(hsla(t.scroll))
                                .group_hover("chat-thumb", |s| s.bg(hsla(t.scroll_hover))),
                        ),
                ),
        )
    }

    fn render_body(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let area = div().id("chat-body").relative().flex_1().min_h(px(0.0)).w_full();
        if let Some(task) = self.place.as_deref().and_then(|id| self.chat().task(id))
            && task.kind == trunkr_chat::model::TaskKind::Command
        {
            return area.child(self.render_output(t, cx)).into_any_element();
        }
        if self.shown.is_empty() {
            return area.child(self.render_empty(t, cx)).into_any_element();
        }
        let behind =
            self.list.is_scrolled_to_end() == Some(false) && !self.list.is_following_tail();
        area.on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .cursor_text()
            .child(list(self.list.clone(), cx.processor(Self::row)).size_full())
            .children(self.bar(t, cx))
            .when(behind, |d| d.child(self.render_down(t, cx)))
            .into_any_element()
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        self.texts.borrow_mut().begin();
        let head = self.render_head(&t, cx);
        let find = self.render_find(&t, cx);
        let body = self.render_body(&t, cx);
        let dock = self.render_dock(&t, cx);
        div()
            .id("chat")
            .key_context("Chat")
            .debug_selector(|| "chat".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            .text_color(hsla(t.text))
            .text_size(px(self.size))
            .line_height(relative(1.55))
            .font_family(ui_font())
            .capture_action(cx.listener(Self::copy))
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(Self::up))
            .capture_action(cx.listener(Self::down))
            .capture_action(cx.listener(Self::paste))
            .capture_key_down(cx.listener(Self::key))
            .children(head)
            .children(find)
            .child(body)
            .child(dock)
    }
}
