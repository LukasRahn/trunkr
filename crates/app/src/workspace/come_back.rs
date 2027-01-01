//! Agents go on after a restart, in the window. [`CameBack`] says who was at work when the last run
//! ended and what becomes of each. Here they come back one after the other, the pane in front
//! first, and each hears once what happened (`trunkr_pulse::come_back::words`). One that may not go
//! on by itself waits with the reason ([`Step::Waits`]), until the user lets it
//! ([`Workspace::go_on`]) or writes to it; one that waited for the user has its question again.
//!
//! What is at work in this run is written down as it changes ([`Workspace::note_work`]): for the
//! start after this run, however that ends. Who has yet to go on stands in it too.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{App, AppContext as _, Context, Window};
use trunkr_chat::model::{Chat, Outcome, Task, TaskKind};
use trunkr_config::atomic::write_atomic;
use trunkr_core::agents::find;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, leaf_id, starter_of};
use trunkr_pulse::agent_session::{Thread, resume_sessions_on};
use trunkr_pulse::come_back::note::Note;
use trunkr_pulse::come_back::words::{Now, Told, behind};
use trunkr_pulse::come_back::{At, Entry, Fate, GoOn, Way, Why, server};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::{Agent, Key, PulseInfo, Status};
use trunkr_ui::mono_ms;

use super::{Message, Workspace};
use crate::come_back::{Back, CameBack};
use crate::launch::{Launch, NOT_HERE};

/// The next one's turn comes after this long, whatever the one before does.
const TURN: Duration = Duration::from_secs(6);
/// And never sooner than this after that one is up, for the computer's sake: each starts a program.
const PAUSE: Duration = Duration::from_secs(1);
/// One that was told and does nothing for this long waits for the user.
const SILENT: Duration = Duration::from_secs(90);
/// A terminal that ran on has said by then what it is at.
const SPOKEN: Duration = Duration::from_secs(30);
/// Until what waits in the chats was read, which the system's keystore may hold up.
const READ: Duration = Duration::from_secs(10);
/// Between the two keys that stop an agent which takes the first for a question.
const SECOND_ESC: Duration = Duration::from_millis(150);
/// Between two writes of the note.
const GAP: Duration = Duration::from_millis(500);
/// While somebody works the note is no older than this: a hard end is dated by it, and a long turn
/// changes nothing in it.
const ALIVE: Duration = Duration::from_secs(10 * 60);

/// The one line about those that wait.
const WAITS: &str = "come-back";

/// A terminal whose agent goes on by itself, as the start left it.
pub(crate) enum Later {
    /// It starts once its turn comes, with its server's name.
    Starts(Box<Launch>, Option<String>),
    /// It has started without its agent.
    Cannot(Why),
}

/// What keeps the agent of a pane from going on that starts as `launched` says.
pub(crate) fn in_the_way(launched: &Result<Launch, String>) -> Option<Why> {
    match launched {
        Err(why) if why == NOT_HERE => Some(Why::Folder),
        Err(_) => Some(Why::Start),
        Ok(launch) if launch.account_error.is_some() => Some(Why::Account),
        Ok(launch) if launch.held.is_some() => Some(Why::Command),
        Ok(_) => None,
    }
}

/// Where an agent is on its way back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Its terminal ran on: it is told nothing, and says itself what it is at.
    RanOn,
    InLine,
    /// It was told to go on, when (`mono_ms`), and has yet to begin.
    Told(u64),
    /// The user stopped it before it began: it is stopped as it does.
    Stops,
    /// It goes on, in its first turn.
    Goes,
    /// Its question is up again.
    Asked,
    Waits(Why),
}

/// An agent that was at work when the last run ended.
pub(super) struct Comes {
    pub(super) back: Back,
    pub(super) step: Step,
    /// Since when that is so (`mono_ms`).
    pub(super) since: u64,
    /// What it was told, once it was.
    said: Option<String>,
    /// The line under its terminal has said for long enough that it goes on.
    known: bool,
    /// A terminal's that has not started yet.
    start: Option<(Box<Launch>, Option<String>)>,
    /// A chat starts once this says so, or is gone.
    gate: Option<Sender<()>>,
}

#[derive(Default)]
pub(super) struct ComeBack {
    who: HashMap<PaneId, Comes>,
    /// Those that went on and have got done, until the user looks.
    went: HashSet<PaneId>,
    /// The one whose turn it is, and since when.
    turn: Option<(PaneId, u64)>,
    /// Looks whether the next one's turn has come.
    beat: Option<gpui::Task<()>>,
    /// When they began to come back (`mono_ms`).
    began: u64,
    /// What a pane's agent hears with its next start.
    says: HashMap<PaneId, String>,
    book: Option<Book>,
}

/// The note this run writes.
struct Book {
    file: PathBuf,
    /// As it was given to the disk last.
    note: Note,
    /// Its number, and the one the disk has.
    number: u64,
    disk: Arc<Disk>,
    /// Somebody writes it, and looks at it again after that.
    writes: Option<gpui::Task<()>>,
    /// The end stands in it: nothing is written any more.
    over: bool,
}

#[derive(Default)]
struct Disk {
    has: AtomicU64,
    /// One write at a time.
    turn: Mutex<()>,
}

impl Comes {
    fn new(back: Back, step: Step) -> Comes {
        Comes { back, step, since: mono_ms(), said: None, known: false, start: None, gate: None }
    }

    /// `false`: it is there already.
    fn steps_to(&mut self, step: Step) -> bool {
        let new = self.step != step;
        if new {
            (self.step, self.since, self.known) = (step, mono_ms(), false);
        }
        new
    }
}

struct Page {
    file: PathBuf,
    note: Note,
    number: u64,
    disk: Arc<Disk>,
}

impl Page {
    /// Whether the disk has it, or a later one.
    fn save(self) -> bool {
        let _turn = self.disk.turn.lock().unwrap_or_else(|e| e.into_inner());
        if self.disk.has.load(Ordering::SeqCst) >= self.number {
            return true;
        }
        let written: io::Result<()> = write_atomic(&self.file, self.note.to_json().as_bytes());
        match written {
            Ok(()) => self.disk.has.store(self.number, Ordering::SeqCst),
            Err(ref e) => log::error!("who is at work is not written down: {e}"),
        }
        written.is_ok()
    }
}

impl Book {
    fn new(file: PathBuf, note: Note) -> Book {
        let (number, disk, writes, over) = (0, Arc::default(), None, false);
        Book { file, note, number, disk, writes, over }
    }

    /// `agents` as the disk is to have them. `None`: it has.
    fn page(&mut self, agents: Vec<Entry>, end: Option<Way>) -> Option<Page> {
        let now = epoch_now_ms();
        let has = self.disk.has.load(Ordering::SeqCst) == self.number;
        let works = |e: &Entry| matches!(e.at, At::Works | At::Runs) && e.waits.is_none();
        let old = now.saturating_sub(self.note.written) >= ALIVE.as_millis() as u64;
        let old = old && agents.iter().any(works);
        if has && self.note.agents == agents && end.is_none() && !old {
            return None;
        }
        (self.note.agents, self.note.written) = (agents, now);
        self.note.end = end.map(|way| (way, now));
        self.number += 1;
        let (note, disk) = (self.note.clone(), self.disk.clone());
        Some(Page { file: self.file.clone(), note, number: self.number, disk })
    }
}

/// Whether the agent of `chat` hears of the end of a command it left running. A server's never comes.
fn waits_for_command(chat: &Chat) -> bool {
    let runs = |t: &&Task| t.listed() && t.status.runs() && t.kind == TaskKind::Command;
    let waits = |t: &Task| {
        let call = chat.thread_of(t.parent.as_deref()).and_then(|all| all.tool(t.tool.as_deref()?));
        // A task is called what the agent says it is for; its call has the line itself.
        let line = call.map_or(&t.title, |call| &call.title);
        call.is_some_and(|call| call.name == "Monitor") || !server::runs_on(line)
    };
    chat.tasks.iter().filter(runs).any(waits)
}

/// `launch` says `words` to its agent, which goes on with conversation `thread`. `false`: it does
/// not go on with that, or takes none.
fn says(launch: &mut Launch, thread: &Thread, words: &str) -> bool {
    let Some(def) = find(thread.agent.name()) else { return false };
    let far = launch.far.as_mut().and_then(|far| far.resume.as_mut());
    let mut said = false;
    for lines in [Some(&mut launch.lines), far.map(|far| &mut far.lines)].into_iter().flatten() {
        if let Some(last) = lines.last_mut()
            && let Some(line) = behind(def, last, &thread.id, words)
        {
            (*last, said) = (line, true);
        }
    }
    said
}

impl Workspace {
    // ---- who comes back ------------------------------------------------------------------------

    /// At the start, before a chat begins: what becomes of those that were at work when the last run
    /// ended, `later` the terminals among them that go on by themselves. The first one's turn comes
    /// once the window is up.
    pub(crate) fn come_back(
        &mut self,
        came: CameBack,
        later: Vec<(PaneId, Later)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let CameBack { file, note, who } = came;
        self.comes_back.book = Some(Book::new(file, note));
        let mut later: HashMap<PaneId, Later> = later.into_iter().collect();
        for (id, back) in who {
            let Some(pane) = self.panes.get(&id) else { continue };
            let ran_on = pane.view.read(cx).ran_on();
            // One that waits since an earlier end does so still, at rest in its terminal.
            let waits = back.entry.waits.filter(|why| why.stands() || why.broke_off());
            let step = match back.fate {
                // One that was not at work yet is still to hear how it goes on.
                _ if ran_on && waits.is_none() && back.entry.kept => Step::RanOn,
                Fate::Idle => continue,
                Fate::GoesOn | Fate::Unread => match waits.filter(|_| ran_on) {
                    Some(why) => Step::Waits(why),
                    None => Step::InLine,
                },
                Fate::Asked => Step::Asked,
                Fate::Waits(why) => Step::Waits(why),
            };
            let mut comes = Comes::new(back, step);
            match later.remove(&id) {
                Some(Later::Starts(launch, label)) => comes.start = Some((launch, label)),
                Some(Later::Cannot(why)) => comes.step = Step::Waits(why),
                None => {}
            }
            self.comes_back.who.insert(id, comes);
        }
        cx.defer_in(window, |ws, window, cx| {
            ws.begin_to_go_on(window, cx);
        });
    }

    /// The window is up and the chats are in their panes.
    fn begin_to_go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A terminal whose conversation is gone started anew: there is nothing to go on with.
        let chats = &self.chats;
        let known = |id: &PaneId, comes: &Comes| {
            let agent = self.panes.get(id).map(|pane| &pane.agent);
            let thread = agent.and_then(|agent| agent.remembered.as_ref().or(agent.waits.as_ref()));
            thread == Some(&comes.back.entry.thread)
        };
        self.comes_back.who.retain(|id, comes| match comes.step {
            Step::InLine => comes.start.is_some() || chats.contains_key(id),
            _ => known(id, comes),
        });
        self.comes_back.began = mono_ms();
        self.learn_limits(cx);
        for (id, comes) in self.who_comes_back() {
            if comes.step == Step::Asked && !self.chats.contains_key(&id) {
                cx.defer_in(window, move |ws, _, cx| ws.puts_its_question(id, cx));
            }
        }
        self.tell_who_waits(cx);
        self.note_work(cx);
        self.next_to_go_on(window, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SPOKEN).await;
            let _ = this.update(cx, |ws, cx| {
                ws.comes_back.who.retain(|_, comes| comes.step != Step::RanOn);
                ws.note_work(cx);
            });
        })
        .detach();
    }

    /// When the plans have room again of those that wait at their limit, if anybody knows.
    fn learn_limits(&mut self, cx: &mut Context<Self>) {
        let mut met = Vec::new();
        for (id, comes) in &self.comes_back.who {
            let Some(pane) = self.panes.get(id).filter(|_| comes.step == Step::Waits(Why::Limit))
            else {
                continue;
            };
            let plan = self.plan_of(*id, comes.back.entry.thread.agent);
            let mark = plan.and_then(|key| crate::agents::full(&key, cx));
            if let Some(mark) = mark.filter(|mark| !mark.guess && !pane.limit.is_met()) {
                let until = Some(mark.until);
                if let Some(pane) = self.panes.get_mut(id) {
                    pane.limit.wait_at(Some(until));
                    met.push(*id);
                }
            }
        }
        for id in met {
            self.watch_limit(id, cx);
        }
    }

    /// Pane `id`'s agent waited for the user, and does not say with what itself: a card does.
    fn puts_its_question(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(comes) = self.comes_back.who.get(&id).filter(|c| c.step == Step::Asked) else {
            return;
        };
        let lines = match &comes.back.asked {
            Some(asked) => std::iter::once(format!("{}:", asked.wanted))
                .chain(asked.what.lines().map(str::to_owned))
                .collect(),
            None => vec!["What it asked is only in its conversation".to_owned()],
        };
        self.put_asked(id, lines, cx);
    }

    /// One line for all that only the user lets go on, and why. Not for one alone in view, which says
    /// so itself, nor over Home, which lists them. What waits for a limit has its own word.
    fn tell_who_waits(&mut self, cx: &mut Context<Self>) {
        let mut who = self.who_rests();
        who.retain(|(_, why)| *why != Why::Limit);
        let seen = matches!(who[..], [(id, _)] if self.panes_in_view().contains(&id));
        let Some(&(_, first)) = who.first().filter(|_| !seen && !self.on_home()) else {
            return self.unsay(WAITS, cx);
        };
        let same = who.iter().all(|(_, why)| *why == first);
        // The other reasons are one agent's.
        let same = same && matches!(first, Why::Twice | Why::Offline | Why::SignedOut);
        let said = match who[..] {
            [(id, why)] => Message::waits(id, self.pane_label(id, cx), why.line()),
            _ => {
                let line = if same { first.line() } else { "Since the restart" };
                Message::news(format!("{} agents wait", who.len()), line).of_who_waits()
            }
        };
        let said = match first.about().filter(|_| same || who.len() == 1) {
            Some(about) => said.why(about),
            None => said,
        };
        let told = self.messages.stack.kept(WAITS);
        if told.is_some_and(|card| (card.title.clone(), card.line.clone()) == said.words()) {
            return;
        }
        let said = said.stays(WAITS);
        self.say(said.action("Go on", |ws, window, cx| ws.go_on_all(window, cx)), cx);
    }

    /// Why the agent of pane `id`, which went on, is not done though its turn is over.
    pub(super) fn broke_off(&self, id: PaneId, cx: &App) -> Option<Why> {
        let step = match self.comes_back.who.get(&id)?.step {
            step @ (Step::Told(_) | Step::Goes) => {
                self.stopped_by(id, self.panes.get(&id)?.pulse.last.as_ref()?, step, cx)?
            }
            step => step,
        };
        match step {
            Step::Waits(why) => Some(why),
            _ => None,
        }
    }

    /// Whether the chat that begins in pane `id` waits for its turn to start: it does once the answer
    /// comes. Gone without one, it is not wanted any more.
    pub(super) fn waits_its_turn(&mut self, id: PaneId) -> Option<Receiver<()>> {
        let comes = self.comes_back.who.get_mut(&id).filter(|c| c.step == Step::InLine)?;
        let (gate, opens) = async_channel::bounded(1);
        comes.gate = Some(gate);
        Some(opens)
    }

    /// Those that were at work when the last run ended and have not gone on yet, or are about to, in
    /// the order of their panes.
    pub(super) fn who_comes_back(&self) -> Vec<(PaneId, &Comes)> {
        let mut all: Vec<_> = self.comes_back.who.iter().map(|(id, comes)| (*id, comes)).collect();
        all.sort_by_key(|(id, _)| *id);
        all
    }

    /// Whether the agent of pane `id` was at work and hears nothing yet, from nobody but the user: its
    /// turn has not come, or it waits for them.
    pub(super) fn rests_for_now(&self, id: PaneId) -> bool {
        let step = self.comes_back.who.get(&id).map(|comes| comes.step);
        matches!(step, Some(Step::InLine | Step::Asked | Step::Waits(_)))
    }

    /// The agent of pane `id` was at work in `thread` as the last run ended, and waits since.
    #[cfg(test)]
    pub(super) fn waits_since(&mut self, id: PaneId, thread: Thread, why: Why) {
        use trunkr_pulse::come_back::{Ended, How};
        let (pane, since) = (leaf_id(id), epoch_now_ms());
        let (at, waits) = (At::Works, None);
        let entry = Entry { pane, thread, at, since, agents: 0, commands: 0, kept: false, waits };
        let ended = Ended { how: How::Crash, at: since };
        let back = Back { entry, fate: Fate::Waits(why), ended, asked: None };
        self.comes_back.who.insert(id, Comes::new(back, Step::Waits(why)));
    }

    /// Whether the agent of pane `id` was at work and is about to go on without the user.
    pub(super) fn comes_back_soon(&self, id: PaneId) -> bool {
        let step = self.comes_back.who.get(&id).map(|comes| comes.step);
        matches!(step, Some(Step::InLine | Step::Told(_)))
    }

    // ---- one after the other -------------------------------------------------------------------

    /// The next one goes on, if its turn has come: the pane in front before all, then those in view.
    pub(super) fn next_to_go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit.under_way {
            return;
        }
        if let Some((_, since)) = self.comes_back.turn
            && mono_ms().saturating_sub(since) < TURN.as_millis() as u64
        {
            return;
        }
        self.comes_back.turn = None;
        // What waits in a chat goes out behind what it hears: that has to be there first.
        let reads = self.unsent.reads()
            && mono_ms().saturating_sub(self.comes_back.began) < READ.as_millis() as u64;
        let ready = |id: &PaneId| {
            let comes = &self.comes_back.who[id];
            comes.step == Step::InLine && !(reads && self.chats.contains_key(id))
        };
        let mut line: Vec<PaneId> = self.comes_back.who.keys().copied().filter(ready).collect();
        let view = self.panes_in_view();
        line.sort_by_key(|id| (*id != self.active, !view.contains(id), *id));
        let Some(id) = line.first().copied() else {
            if reads {
                self.look_again(READ, window, cx);
            }
            return;
        };
        self.comes_back.turn = Some((id, mono_ms()));
        self.goes_on_now(id, false, window, cx);
        self.look_again(TURN, window, cx);
    }

    fn look_again(&mut self, after: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.comes_back.beat = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                // The one whose turn it was may still be on its way.
                ws.comes_back.turn = None;
                ws.next_to_go_on(window, cx);
            });
        }));
    }

    /// The turn of pane `id` is over: it goes on, waits, or is gone.
    fn turn_over(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.comes_back.turn.take_if(|(one, _)| *one == id).is_some() {
            self.look_again(PAUSE, window, cx);
        }
    }

    /// What waited in the chats was read: they may go on.
    pub(super) fn may_go_on(&self, cx: &mut Context<Self>) {
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let _ = main
                .update(cx, |_, window, cx| this.update(cx, |ws, cx| ws.next_to_go_on(window, cx)));
        })
        .detach();
    }

    /// The user looks at pane `id`: it does not wait for its turn any more.
    pub(super) fn goes_first(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let waits = self.comes_back.who.get(&id).is_some_and(|c| c.step == Step::InLine);
        if waits && !self.unsent.reads() && !self.quit.under_way {
            cx.defer_in(window, move |ws, window, cx| ws.goes_on_now(id, false, window, cx));
        }
    }

    /// The agent of pane `id` goes on: it starts where it does not run, and hears what happened, or
    /// is to put its question `again`.
    fn goes_on_now(
        &mut self,
        id: PaneId,
        again: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let words = self.told(id, again, cx);
        let chat = self.chats.get(&id).cloned();
        let Some(comes) = self.comes_back.who.get_mut(&id) else { return };
        if comes.step != Step::InLine {
            return;
        }
        let (start, gate) = (comes.start.take(), comes.gate.take());
        let (thread, since) = (comes.back.entry.thread.clone(), comes.back.entry.since);
        let unread = comes.back.fate == Fate::Unread;
        comes.said = (!unread).then(|| words.clone());
        self.is_told_now(id, cx);
        if let Some((mut launch, label)) = start {
            if !says(&mut launch, &thread, &words) {
                self.comes_back.who.remove(&id);
            }
            let theme = crate::theme::palette(cx);
            return self.start_shell(id, Ok(*launch), label, theme, window, cx);
        }
        let Some(chat) = chat else {
            self.comes_back.says.insert(id, words);
            return self.restart_chat(id, window, cx);
        };
        // Without its conversation there is nothing to tell it of, only what waits for it.
        let first = (!unread && self.is_in_thread(id, &thread, cx)).then_some(words);
        // Signed out, it only hears of a sign-in as it starts.
        let runs = chat.update(cx, |chat, cx| {
            chat.comes_back(first, since, cx);
            chat.runs() && !chat.chat().signed_out
        });
        match gate {
            Some(gate) => _ = gate.try_send(()),
            None if !runs => self.restart_chat(id, window, cx),
            None => {}
        }
    }

    /// Whether the chat in pane `id` is in conversation `thread`, or about to be.
    fn is_in_thread(&self, id: PaneId, thread: &Thread, cx: &App) -> bool {
        self.talk_of(id, cx).as_deref() == Some(thread.id.as_str())
    }

    /// Pane `id` starts again, with conversation `on`. One that only its start kept from going on goes
    /// on with that, if it is its own; whatever else starts there is the user's.
    pub(super) fn comes_along(&mut self, id: PaneId, on: Option<&Thread>, cx: &mut Context<Self>) {
        let Some(comes) = self.comes_back.who.get_mut(&id) else { return };
        let again = on == Some(&comes.back.entry.thread);
        use Why::{Account, Command, Folder, SignedOut, Start};
        let held = |why| matches!(why, Folder | Start | Account | Command | SignedOut);
        let goes = match comes.step {
            Step::Told(_) => return,
            Step::InLine => true,
            Step::Waits(why) => held(why),
            Step::RanOn | Step::Stops | Step::Goes | Step::Asked => false,
        };
        if !again || !goes {
            self.comes_back.who.remove(&id);
            return;
        }
        (comes.start, comes.gate) = (None, None);
        let since = comes.back.entry.since;
        let words = self.told(id, false, cx);
        if let Some(comes) = self.comes_back.who.get_mut(&id) {
            comes.said = Some(words.clone());
        }
        self.is_told_now(id, cx);
        match self.chats.get(&id).cloned() {
            Some(chat) => chat.update(cx, |chat, cx| chat.comes_back(Some(words), since, cx)),
            None => _ = self.comes_back.says.insert(id, words),
        }
    }

    /// Whether the start of pane `id` has something to say to its agent.
    pub(super) fn says_something(&self, id: PaneId) -> bool {
        self.comes_back.says.contains_key(&id)
    }

    /// The start of pane `id`, which goes on with `thread` as `launched` says, tells its agent what
    /// it is to hear.
    pub(super) fn says_at_start(
        &mut self,
        id: PaneId,
        launched: &mut Result<Launch, String>,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) {
        let Some(words) = self.comes_back.says.remove(&id) else { return };
        let why = in_the_way(launched);
        let said = |launch: &mut Launch| thread.is_some_and(|t| says(launch, t, &words));
        if why.is_some() || !launched.as_mut().is_ok_and(said) {
            self.waits_now(id, why.unwrap_or(Why::Start), cx);
        }
    }

    fn waits_now(&mut self, id: PaneId, why: Why, cx: &mut Context<Self>) {
        if let Some(comes) = self.comes_back.who.get_mut(&id) {
            comes.steps_to(Step::Waits(why));
            self.tell_who_waits(cx);
        }
    }

    /// What pane `id`'s agent hears; `again`: to put its question again.
    fn told(&self, id: PaneId, again: bool, cx: &App) -> String {
        let Some(comes) = self.comes_back.who.get(&id) else { return String::new() };
        let mine = |helper: &PaneId| self.leaf(*helper).and_then(starter_of) == Some(id);
        let mut helpers: Vec<PaneId> = self.panes.keys().copied().filter(mine).collect();
        helpers.sort_unstable();
        let now = |helper: PaneId| match self.comes_back.who.get(&helper).map(|c| c.step) {
            Some(Step::RanOn) => Now::RunsOn,
            Some(Step::InLine | Step::Told(_) | Step::Goes) => Now::GoesOn,
            Some(Step::Asked | Step::Waits(_)) => Now::Waits,
            Some(Step::Stops) => Now::Rests,
            None if self.agent_works(helper, cx) => Now::RunsOn,
            None => Now::Rests,
        };
        let named = |helper: PaneId| (self.label_for_agents(helper, cx), now(helper));
        let told = Told {
            ended: comes.back.ended,
            now: epoch_now_ms(),
            entry: &comes.back.entry,
            helpers: helpers.into_iter().map(named).collect(),
        };
        if again { told.asks_again() } else { told.line() }
    }

    /// It is told now. One that does nothing after that is the user's after a while.
    fn is_told_now(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(comes) = self.comes_back.who.get_mut(&id) else { return };
        let told = Step::Told(mono_ms());
        comes.steps_to(told);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SILENT).await;
            let _ = this.update(cx, |ws, cx| {
                let step = ws.comes_back.who.get(&id).map(|c| c.step);
                if step == Some(told) && !ws.asks_user(id, cx) {
                    ws.waits_now(id, Why::Silent, cx);
                    ws.note_work(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---- the user's word -----------------------------------------------------------------------

    /// The user lets the agent of pane `id` go on, which waits; one that asked something asks again.
    pub(super) fn go_on(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comes) = self.comes_back.who.get_mut(&id) else { return };
        let again = comes.step == Step::Asked;
        if again || matches!(comes.step, Step::Waits(_)) {
            comes.steps_to(Step::InLine);
            self.goes_on_now(id, again, window, cx);
            self.fewer_wait(cx);
            self.note_work(cx);
            cx.notify();
        }
    }

    /// The line about those that wait follows them, where it still stands, and goes with the last.
    fn fewer_wait(&mut self, cx: &mut Context<Self>) {
        if self.messages.stack.kept(WAITS).is_some() {
            self.tell_who_waits(cx);
        }
    }

    /// Those that rest until the user lets them go on, and why. Not where that is known to help
    /// nothing: at a limit that holds, and before the user agreed to the pane's command.
    fn who_rests(&self) -> Vec<(PaneId, Why)> {
        let held = |id: PaneId| self.panes.get(&id).is_some_and(|pane| pane.held.is_some());
        let rests = |(id, comes): (PaneId, &Comes)| match comes.step {
            Step::Waits(Why::Command) if held(id) => None,
            Step::Waits(why) => (!self.limit_holds(id)).then_some((id, why)),
            _ => None,
        };
        self.who_comes_back().into_iter().filter_map(rests).collect()
    }

    pub(super) fn any_rests(&self) -> bool {
        !self.who_rests().is_empty()
    }

    /// Home shows, which lists them all.
    pub(super) fn home_says_who_waits(&mut self, cx: &mut Context<Self>) {
        self.unsay(WAITS, cx);
        self.home_says_it(cx);
    }

    /// All that wait, one after the other.
    pub(super) fn go_on_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (id, _) in self.who_rests() {
            if let Some(comes) = self.comes_back.who.get_mut(&id) {
                comes.steps_to(Step::InLine);
            }
        }
        self.unsay(WAITS, cx);
        self.next_to_go_on(window, cx);
        self.note_work(cx);
        cx.notify();
    }

    /// The user leaves the agent of pane `id` at rest, or stops it on its way: nobody asks about it
    /// again. Its conversation is there, in a terminal that waited for its turn too.
    pub(super) fn stays_put(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut comes) = self.comes_back.who.remove(&id) else { return };
        self.comes_back.says.remove(&id);
        if let Some(chat) = self.chats.get(&id).cloned() {
            // A turn that runs it stopped itself.
            chat.update(cx, |chat, _| chat.stays());
        } else if let Some((launch, label)) = comes.start.take() {
            let theme = crate::theme::palette(cx);
            self.start_shell(id, Ok(*launch), label, theme, window, cx);
        } else {
            match comes.step {
                // It has its word already: it is stopped as it begins with it.
                Step::Told(_) => {
                    comes.steps_to(Step::Stops);
                    self.comes_back.who.insert(id, comes);
                    return self.after_that(id, window, cx);
                }
                Step::Goes => self.stop_terminal(id, cx),
                _ => {}
            }
        }
        // Its start still waits for its turn.
        if let Some(gate) = comes.gate {
            let _ = gate.try_send(());
        }
        self.after_that(id, window, cx);
    }

    /// The user had their say about pane `id`.
    fn after_that(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.turn_over(id, window, cx);
        self.fewer_wait(cx);
        self.note_work(cx);
        self.feed_chat(id, cx);
        cx.notify();
    }

    /// Stops the turn of the agent in terminal `id`, as the user's Esc does.
    fn stop_terminal(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(&id) else { return };
        let view = pane.view.clone();
        view.update(cx, |view, cx| view.stop_turn(cx));
        // One Esc only asks for the other there.
        if pane.agent.remembered.as_ref().is_some_and(|t| t.agent == Agent::OpenCode) {
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(SECOND_ESC).await;
                view.update(cx, |view, cx| view.stop_turn(cx));
            })
            .detach();
        }
    }

    /// The user types into pane `id`: whatever its agent does next is theirs.
    pub(super) fn typed_on_the_way(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let step = self.comes_back.who.get(&id).map(|comes| comes.step);
        if matches!(step, Some(Step::Stops | Step::Goes)) {
            self.comes_back.who.remove(&id);
            self.note_work(cx);
            cx.notify();
        }
    }

    // ---- what the panes say --------------------------------------------------------------------

    /// Pane `id`'s agent has the new status `info`: whoever was on its way back may be there.
    pub(super) fn come_back_heard(
        &mut self,
        id: PaneId,
        info: &PulseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(step) = self.comes_back.who.get(&id).map(|comes| comes.step) {
            let works = self.raw_state(id) == Some(AgentState::Working);
            // Its question is up in the chat itself, or nobody says what it was.
            let asks = self.chats.get(&id).map(|chat| !chat.read(cx).chat().asks.is_empty());
            if step == Step::Asked && asks == Some(false) && info.key == Some(Key::Ready) {
                cx.defer_in(window, move |ws, _, cx| ws.puts_its_question(id, cx));
            }
            let over = info.status == Status::Exited || info.key == Some(Key::Idle);
            if step == Step::Stops && works {
                self.stop_terminal(id, cx);
            }
            let next = match step {
                Step::Told(_) if over => Some(Step::Waits(Why::Start)),
                Step::Goes | Step::Stops if over => None,
                Step::Stops => (!works).then_some(step),
                Step::Asked if asks == Some(true) => None,
                Step::Told(_) if works => Some(Step::Goes),
                Step::Told(_) | Step::Goes => self.stopped_by(id, info, step, cx).or(Some(step)),
                // It speaks for itself, or the user wrote to it.
                Step::RanOn => None,
                Step::InLine | Step::Asked | Step::Waits(_) if works => None,
                Step::InLine | Step::Asked | Step::Waits(_) => Some(step),
            };
            // Its first turn is over, well or by the user's stop. But that it has started one says
            // when it is at work already, as it was told on its start line; a stop there is typed
            // ([`Self::typed_on_the_way`]).
            let starts = info.agent == Agent::Claude && info.key == Some(Key::Ready);
            let starts = starts && !self.chats.contains_key(&id);
            let at_it =
                matches!(self.raw_state(id), Some(AgentState::Working | AgentState::NeedsYou));
            let rests = step == Step::Goes && !at_it && !starts;
            match next.filter(|next| !(rests && *next == Step::Goes)) {
                Some(next) => {
                    let new = self.comes_back.who.get_mut(&id).is_some_and(|c| c.steps_to(next));
                    if new && next == Step::Goes {
                        self.line_ends(id, cx);
                    }
                    if new && matches!(next, Step::Waits(_)) {
                        self.tell_who_waits(cx);
                    }
                    if new {
                        cx.notify();
                    }
                }
                None => {
                    if rests && self.raw_state(id) == Some(AgentState::Done) {
                        self.comes_back.went.insert(id);
                    }
                    self.comes_back.who.remove(&id);
                    self.drop_asked(id, cx);
                    cx.notify();
                }
            }
            self.fewer_wait(cx);
            if !matches!(next, Some(Step::Told(_) | Step::InLine)) {
                self.turn_over(id, window, cx);
            }
        }
        self.note_work(cx);
    }

    /// Why pane `id`'s agent, which was told to go on, waits after all.
    fn stopped_by(&self, id: PaneId, info: &PulseInfo, step: Step, cx: &App) -> Option<Step> {
        let pane = self.panes.get(&id)?;
        if pane.limit.is_met() {
            return Some(Step::Waits(Why::Limit));
        }
        if self.chats.get(&id).is_some_and(|chat| chat.read(cx).chat().signed_out) {
            return Some(Step::Waits(Why::SignedOut));
        }
        let failed = step == Step::Goes && info.failed;
        failed.then(|| Step::Waits(info.broke.unwrap_or(Why::Failed)))
    }

    /// The turn that pane `id`'s agent went on with ended at its plan's limit, as it turns out.
    pub(super) fn broke_at_limit(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let comes = self.comes_back.who.get_mut(&id);
        if let Some(comes) = comes.filter(|c| c.step == Step::Waits(Why::Failed)) {
            comes.step = Step::Waits(Why::Limit);
            self.fewer_wait(cx);
            self.note_work(cx);
        }
    }

    /// The start of pane `id` came to nothing: `why` its agent does not go on.
    pub(super) fn cannot_go_on(
        &mut self,
        id: PaneId,
        why: Why,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let told = |c: &Comes| matches!(c.step, Step::InLine | Step::Told(_));
        if self.comes_back.who.get(&id).is_some_and(told) {
            self.waits_now(id, why, cx);
            self.turn_over(id, window, cx);
            self.note_work(cx);
        }
    }

    /// A terminal of pane `id` runs, or says why it does not.
    pub(super) fn came_up(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(&id) else { return };
        let why = match (&pane.account_error, pane.refusal.as_deref()) {
            (Some(_), _) => Why::Account,
            (None, Some(NOT_HERE)) => Why::Folder,
            (None, Some(_)) => Why::Start,
            (None, None) => return,
        };
        self.cannot_go_on(id, why, window, cx);
    }

    /// Pane `id` closes.
    pub(super) fn gone_for_good(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.comes_back.who.remove(&id);
        self.comes_back.went.remove(&id);
        self.comes_back.says.remove(&id);
        self.fewer_wait(cx);
        self.note_work(cx);
    }

    // ---- what this run writes down -------------------------------------------------------------

    /// What pane `id`'s agent does, as if nobody had looked.
    fn raw_state(&self, id: PaneId) -> Option<AgentState> {
        self.panes.get(&id)?.pulse.since.map(|(state, _)| state)
    }

    /// What pane `id`'s agent is at, with how many subagents and commands of its run.
    fn at(&self, id: PaneId, cx: &App) -> Option<(At, usize, usize)> {
        let pane = self.panes.get(&id)?;
        let state = self.raw_state(id)?;
        let chat = self.chats.get(&id).map(|chat| chat.read(cx).chat());
        let (agents, commands) = match chat {
            Some(chat) => chat.running(),
            None => {
                let sub = pane.pulse.last.as_ref().and_then(|info| info.sub).unwrap_or(0.0);
                (sub as usize, 0)
            }
        };
        // What still runs beside it does not make it go on.
        let stopped = |chat: &Chat| {
            chat.thread.turns().last().is_some_and(|turn| turn.outcome == Some(Outcome::Stopped))
        };
        let at = if self.failover_holds(id, cx) || pane.limit.is_met() {
            At::Limit
        } else if state == AgentState::NeedsYou || self.question_of(id).is_some() {
            // Whether it may work in the folder, and who is signed in, it asks at each start.
            if self.chats.get(&id).is_some_and(|chat| chat.read(cx).asks_at_start()) {
                return None;
            }
            At::Asks
        } else if state == AgentState::Working {
            At::Works
        } else if !chat.is_some_and(stopped) && (agents > 0 || chat.is_some_and(waits_for_command))
        {
            At::Runs
        } else {
            return None;
        };
        Some((at, agents, commands))
    }

    /// Who is at work now, or was when the last run ended and has yet to go on.
    fn at_work(&self, cx: &App) -> Vec<Entry> {
        let mut all: Vec<Entry> =
            self.panes.keys().filter_map(|&id| self.work_of(id, cx)).collect();
        all.sort_by(|a, b| a.pane.cmp(&b.pane));
        all
    }

    /// Pane `id` among [`Self::at_work`].
    pub(super) fn work_of(&self, id: PaneId, cx: &App) -> Option<Entry> {
        let pane = self.panes.get(&id)?;
        let kept = pane.view.read(cx).on_holder();
        let now = self.at(id, cx);
        let says = |c: &&Comes| c.step != Step::Goes || now.is_none();
        if let Some(comes) = self.comes_back.who.get(&id).filter(says) {
            let (at, waits) = match comes.step {
                Step::Stops => return None,
                Step::Waits(Why::Limit) => (At::Limit, Some(Why::Limit)),
                Step::Waits(why) => (comes.back.entry.at, Some(why)),
                Step::Asked => (At::Asks, Some(Why::Asked)),
                _ => (comes.back.entry.at, None),
            };
            return Some(Entry { at, waits, kept, ..comes.back.entry.clone() });
        }
        if let Some(work) = self.rested_from(id) {
            return Some(work.clone());
        }
        let thread = pane.agent.remembered.clone().filter(|_| pane.launch.ssh.is_none())?;
        let (at, agents, commands) = now?;
        let since = pane.pulse.leaves(None)?.since;
        let pane = leaf_id(id);
        Some(Entry { pane, thread, at, since, agents, commands, kept, waits: None })
    }

    /// How many of the agents that end with the app go on by themselves after the next start; `ends`:
    /// the terminals end too.
    pub(super) fn how_many_go_on(&self, ends: bool, cx: &App) -> usize {
        let settings = crate::config::settings(cx);
        if !resume_sessions_on(settings) || GoOn::of(settings) != GoOn::Itself {
            return 0;
        }
        let goes = |entry: &Entry| {
            let works = matches!(entry.at, At::Works | At::Runs);
            works && !entry.waits.is_some_and(Why::stands) && (ends || !entry.kept)
        };
        self.at_work(cx).iter().filter(|entry| goes(entry)).count()
    }

    /// Writes down who is at work, if that is news: at once, away from the window, and one write
    /// after the other.
    pub(super) fn note_work(&mut self, cx: &mut Context<Self>) {
        self.tell_chats(cx);
        if self.comes_back.book.as_ref().is_none_or(|book| book.over || book.writes.is_some()) {
            return;
        }
        let Some(page) = self.next_page(cx) else { return };
        let writes = cx.spawn(async move |this, cx| {
            let mut page = page;
            loop {
                let saved = cx.background_spawn(async move { page.save() }).await;
                cx.background_executor().timer(GAP).await;
                let next = this.update(cx, |ws, cx| {
                    // A disk that takes nothing is tried again with the next change.
                    let next = if saved { ws.next_page(cx) } else { None };
                    if next.is_none()
                        && let Some(book) = &mut ws.comes_back.book
                    {
                        book.writes = None;
                    }
                    next
                });
                let Ok(Some(next)) = next else { return };
                page = next;
            }
        });
        if let Some(book) = &mut self.comes_back.book {
            book.writes = Some(writes);
        }
    }

    fn next_page(&mut self, cx: &App) -> Option<Page> {
        let agents = self.at_work(cx);
        self.comes_back.book.as_mut().filter(|book| !book.over)?.page(agents, None)
    }

    /// The app ends: how, and who was at work, on this thread. `ends`: the terminals end with it.
    /// Only the first word counts: behind it everybody stops.
    pub(super) fn note_end(&mut self, ends: bool, cx: &App) {
        if self.comes_back.book.as_ref().is_none_or(|book| book.over) {
            return;
        }
        let way = match self.quit.under_way {
            false => Way::Computer,
            true if crate::updates::starts_again(cx) => Way::Update,
            true => Way::Quit,
        };
        let mut agents = self.at_work(cx);
        agents.iter_mut().for_each(|entry| entry.kept &= !ends);
        let Some(book) = &mut self.comes_back.book else { return };
        book.over = true;
        if let Some(page) = book.page(agents, Some(way)) {
            page.save();
        }
    }
}

mod line;

pub(super) use line::{Came, Since};

#[cfg(test)]
mod tests;
