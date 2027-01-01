//! A conversation with its queue: what the user writes while the agent works waits here, in the
//! app, until the turn is over, so it can still be changed. After a stop or a failure it waits for
//! the user's word: the next message may no longer fit.

use trunkr_pulse::come_back::words;

use crate::engine::{Edit, Engine, Message, Starting};
use crate::model::{Answer, Ask, AskKind, Chat, Kind, Outcome, Phase, Sent, cut};
use crate::offer::Choice;
use crate::unsent::Unsent;

/// How long an agent that is up may take to name its models, in milliseconds.
const NAMES: u64 = 5000;
/// The agent's own word of when it read a message is as old as this at most, in milliseconds.
const NEAR: u64 = 2000;
/// Where a message the agent has read is looked for: among this many of the last entries, or among
/// all of them for an agent that ran on, which may have done a lot since.
const LATE: usize = 400;
/// What waits for the plan's limit goes out this long after the reset, in milliseconds: clocks
/// differ, and one refused again takes a message with it.
pub const MARGIN: u64 = 15_000;

const NO_PICTURES: &str = "The agent takes no pictures: none went along";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    pub id: u64,
    pub message: Message,
    /// It is from before the app started: it stays behind the others until the user lets it go.
    pub kept: bool,
}

/// Why the queue waits for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    Stopped,
    Failed,
    /// It is from before the app started.
    Kept,
}

impl From<Outcome> for Hold {
    fn from(outcome: Outcome) -> Hold {
        match outcome {
            Outcome::Failed => Hold::Failed,
            Outcome::Done | Outcome::Stopped => Hold::Stopped,
        }
    }
}

/// A message the agent got, until it said that it read it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Out {
    message: Message,
    at: u64,
    /// It went out before the app started.
    kept: bool,
}

impl Out {
    /// Whether `chat` has it as one that was read.
    fn read_in(&self, chat: &Chat, among: usize) -> bool {
        let text = cut(self.message.whole().trim());
        let after = |at: u64| at + NEAR >= self.at;
        chat.thread.entries().iter().rev().take(among).enumerate().any(|(i, e)| {
            matches!(&e.kind, Kind::User { text: said, sent: Sent::Read, .. } if *said == text)
                && e.at.map_or(i < LATE, after)
        })
    }
}

/// How an agent goes on after a restart.
struct Back {
    /// What it hears first; `None`: only what waits for it goes out.
    first: Option<Message>,
    /// When the turn began that was cut off.
    since: u64,
}

pub struct Talk {
    pub engine: Box<dyn Engine>,
    queue: Vec<Queued>,
    next: u64,
    /// The queue waits for the user, and why.
    held: Option<Hold>,
    /// How the last turn ended, where that was no good end and the user has not written since.
    halt: Option<Outcome>,
    /// What the agent hears first once it is up, whatever else waits.
    opening: Option<Message>,
    /// What was chosen for it before it started, and since when that waits for its models.
    choice: Option<(Choice, Option<u64>)>,
    now: u64,
    /// The last turn whose end was seen.
    ended: u64,
    /// What went out last.
    last: Option<Message>,
    /// What went out and was not read yet, as far as anybody knows.
    out: Vec<Out>,
    /// What went out to the agent before this one: whether it was read the next one says, once it is
    /// up and has its conversation.
    before: Vec<Out>,
    /// Which of the queue were such messages, and when they had gone out.
    lost: Vec<(u64, u64)>,
    /// The agent goes on after a restart as soon as it is up.
    back: Option<Back>,
    /// Since when the agent waits for an answer.
    asked: Option<u64>,
}

impl Talk {
    pub fn new(engine: Box<dyn Engine>) -> Talk {
        let ended = last_end(engine.chat()).map_or(0, |(turn, _)| turn);
        let (queue, next) = (Vec::new(), 0);
        Talk {
            engine,
            queue,
            next,
            held: None,
            halt: None,
            opening: None,
            choice: None,
            now: 0,
            ended,
            last: None,
            out: Vec::new(),
            before: Vec::new(),
            lost: Vec::new(),
            back: None,
            asked: None,
        }
    }

    /// The agent ran on while no app was there, and `engine` stands where it does
    /// ([`crate::record::replay`]), `at` being when it said something last. What came of its last
    /// turn is heard here first.
    pub fn ran_on(engine: Box<dyn Engine>, at: u64) -> Talk {
        let mut talk = Talk::new(engine);
        talk.now = at;
        if talk.chat().phase != Phase::Working {
            talk.ended = talk.ended.saturating_sub(1);
        }
        talk.asked = (!talk.chat().asks.is_empty()).then_some(at);
        talk.look();
        talk
    }

    /// The messages of `left`, kept at `at`, for an agent that ran on: what went out by itself does
    /// so again. What the agent was sent since is not sent once more, and what it never got waits
    /// for the user's word.
    pub fn go_on_with(&mut self, left: Unsent, at: u64, time: u64) {
        let chat = self.engine.chat();
        let (flows, mut queue) = (left.flows, Vec::new());
        for (i, message) in left.queue.into_iter().enumerate() {
            if !shown(chat, &message, at) {
                self.next += 1;
                queue.push(Queued { id: self.next, message, kept: i >= flows });
            }
        }
        let mut lost = Vec::new();
        for (at, message) in left.out {
            let out = Out { message, at, kept: false };
            if out.read_in(chat, usize::MAX) {
                continue;
            }
            if shown(chat, &out.message, at.saturating_sub(NEAR)) {
                self.out.push(out);
            } else if !words::is_told(&out.message.text) {
                self.next += 1;
                lost.push(Queued { id: self.next, message: out.message, kept: false });
            }
        }
        self.last = self.out.last().map(|out| out.message.clone());
        if !lost.is_empty() {
            self.held = Some(Hold::Failed);
        }
        self.queue = lost.into_iter().chain(queue).chain(self.queue.drain(..)).collect();
        // As it would have been held then.
        if self.flowing() > 0 {
            self.held = self.held.or(self.halt.map(Hold::from));
        }
        self.now = time;
        self.engine.set_now(time);
        self.look();
    }

    /// The agent is up: `engine` talks to it from now on, and the queue stays. A message the last
    /// one never read waits in it again, for the user's word.
    pub fn adopt(&mut self, engine: Box<dyn Engine>) {
        self.before.append(&mut self.out);
        self.stand_in(engine);
        self.settle();
    }

    /// Once the agent has its conversation: what of the messages from before that lacks waits again.
    /// Then one that goes on after a restart does.
    fn settle(&mut self) {
        if self.chat().phase == Phase::Starting {
            return;
        }
        let mut lost = std::mem::take(&mut self.before);
        // A word on a restart is never the user's to send: whoever has the agent go on says it anew.
        lost.retain(|out| !words::is_told(&out.message.text) && !out.read_in(self.chat(), LATE));
        // Where the user wrote first it is theirs, and so is what waits.
        let ready = self.chat().phase == Phase::Ready;
        // Signed out nobody would hear it: the next start does.
        let chat = self.engine.chat();
        let hears = !matches!(chat.phase, Phase::Ended(_)) && !chat.signed_out;
        let back = self.back.take_if(|_| hears);
        let back = back.filter(|_| ready);
        for out in lost.into_iter().rev() {
            if !out.kept {
                self.held = Some(Hold::Failed);
            }
            self.next += 1;
            self.lost.push((self.next, out.at));
            let queued = Queued { id: self.next, message: out.message, kept: out.kept };
            // Before what waited behind it.
            let at = if out.kept { self.flowing() } else { 0 };
            self.queue.insert(at, queued);
        }
        if let Some(back) = back {
            // The agent never got what its turn was to begin with: that says all there is to say.
            let begins = |&&(_, at): &&(u64, u64)| at.abs_diff(back.since) <= NEAR;
            let waits = |&(id, _): &(u64, u64)| self.queue.iter().any(|q| q.id == id);
            let unread = self.lost.iter().filter(begins).any(waits);
            (self.held, self.halt) = (None, None);
            self.queue.iter_mut().for_each(|q| q.kept = false);
            self.opening = back.first.filter(|_| !unread).or(self.opening.take());
        }
    }

    /// After a restart the agent goes on by itself, now or once it is up: `first` is what it hears,
    /// and behind that all goes out that waited. Where it never got the message that the turn began
    /// with, `since` when, that goes out again instead.
    pub fn come_back(&mut self, first: Option<Message>, since: u64, time: u64) {
        self.back = Some(Back { first, since });
        self.now = time;
        self.engine.set_now(time);
        self.settle();
        self.look();
    }

    /// The user wants it to rest after all: whether that was before it began. What was to go out
    /// behind the word waits for them.
    pub fn stay(&mut self) -> bool {
        let told = |first: &mut Message| words::is_told(&first.text);
        let taken = self.opening.take_if(told).is_some();
        if taken && self.flowing() > 0 {
            self.held = Some(Hold::Stopped);
        }
        self.back.take().is_some() || taken
    }

    /// How many go out by themselves. They stand in front.
    pub fn flowing(&self) -> usize {
        self.queue.iter().take_while(|q| !q.kept).count()
    }

    /// How many of them go out without the user's word, as things stand: none where a stop or a
    /// failure holds them, all where that was the plan's limit.
    pub fn goes_out(&self) -> usize {
        let held = self.held.is_some() && self.chat().limit.is_none();
        if held { 0 } else { self.flowing() }
    }

    /// `message` waits behind the others, but not behind one from before.
    fn queue_up(&mut self, message: Message) {
        self.next += 1;
        let at = self.flowing();
        self.queue.insert(at, Queued { id: self.next, message, kept: false });
    }

    /// `engine` stands where the agent will: it knows nothing of what was read.
    pub fn stand_in(&mut self, engine: Box<dyn Engine>) {
        self.ended = last_end(engine.chat()).map_or(0, |(turn, _)| turn);
        self.engine = engine;
    }

    /// What an earlier run of the app left: `queue` waits for the user's word, and so does what of
    /// `out`, sent then and when, the agent turns out not to have read.
    pub fn restore(&mut self, queue: Vec<Message>, out: Vec<(u64, Message)>) {
        for message in queue {
            self.next += 1;
            self.queue.push(Queued { id: self.next, message, kept: true });
        }
        let out = out.into_iter().map(|(at, message)| Out { message, at, kept: true });
        self.before.splice(0..0, out);
        self.settle();
    }

    /// What went out and when, that the agent did not read as far as anybody knows.
    pub fn unread(&self) -> impl Iterator<Item = (u64, &Message)> {
        self.before.iter().chain(&self.out).map(|out| (out.at, &out.message))
    }

    /// The agent takes `choice` before it hears anything.
    pub fn begin_with(&mut self, choice: Choice) {
        self.choice = Some((choice, None));
    }

    /// What the agent was to hear first and has not: for its next start. A word on a restart is said
    /// anew by whoever has it go on.
    pub fn take_opening(&mut self) -> Option<Message> {
        self.opening.take_if(|first| !words::is_told(&first.text))
    }

    /// `message` is the first the agent hears once it is up.
    pub fn open_with(&mut self, message: Message, time: u64) {
        self.opening = Some(message);
        self.now = time;
        self.engine.set_now(time);
        self.look();
    }

    /// The agent goes and starts again: what was said still shows, and the queue stays. What only
    /// its plan's limit held goes on with the next one.
    pub fn pause(&mut self) {
        let chat = self.engine.chat().clone();
        if chat.limit.is_some() && self.held == Some(Hold::Failed) {
            self.held = None;
        }
        (self.halt, self.opening, self.choice) = (None, None, None);
        self.engine = Box::new(Starting::over(chat));
    }

    pub fn chat(&self) -> &Chat {
        self.engine.chat()
    }

    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }

    pub fn held(&self) -> Option<Hold> {
        let flows = self.flowing();
        let held = self.held.filter(|_| flows > 0);
        held.or((flows < self.queue.len()).then_some(Hold::Kept))
    }

    /// Whether messages wait that go out by themselves once the plan's limit is over.
    pub fn goes_on(&self) -> bool {
        self.flowing() > 0 && matches!(self.held, None | Some(Hold::Failed))
    }

    /// Reads one line and lets the queue go on where a turn ended with it.
    pub fn receive(&mut self, line: &str, now: u64) {
        self.now = now;
        self.engine.set_now(now);
        self.engine.receive(line);
        self.settle();
        self.out.retain(|out| !out.read_in(self.engine.chat(), LATE));
        self.note_wait(now);
        self.look();
    }

    /// Sends `message`, or queues it while the agent is not free. `now`: into the turn that runs.
    pub fn submit(&mut self, message: Message, now: bool, time: u64) {
        self.now = time;
        self.engine.set_now(time);
        let phase = &self.chat().phase;
        // Signed out nobody would read it: it waits for the sign-in.
        let free = *phase == Phase::Ready
            && self.chat().asks.is_empty()
            && !self.chat().signed_out
            && !self.begins();
        if free || (now && *phase == Phase::Working && self.engine.steers()) {
            // What the user writes now goes before what waits; that goes on behind it.
            (self.held, self.halt) = (None, None);
            return self.send(message);
        }
        if now {
            // It cannot go into the turn: then it is the next one, and the turn is stopped.
            self.next += 1;
            self.queue.insert(0, Queued { id: self.next, message, kept: false });
            self.interrupt(time);
        } else {
            self.queue_up(message);
        }
    }

    /// Whether a text that is not the user's own would be read at once: not at a limit, and not
    /// after a stop or a failure the user has not answered yet.
    pub fn free(&self) -> bool {
        let chat = self.chat();
        chat.phase == Phase::Ready
            && chat.asks.is_empty()
            && chat.limit.is_none()
            && !chat.signed_out
            && self.halt.is_none()
            && !self.begins()
            && self.flowing() == 0
    }

    /// What was chosen or meant for its start still comes first.
    pub fn begins(&self) -> bool {
        self.choice.is_some() || self.opening.is_some()
    }

    /// A text that is not the user's own: it goes at once, or waits like the rest.
    pub fn wait(&mut self, message: Message, time: u64) {
        self.queue_up(message);
        self.held = self.held.or(self.halt.map(Hold::from));
        self.now = time;
        self.engine.set_now(time);
        self.look();
    }

    pub fn answer(&mut self, number: u64, answer: Answer, time: u64) {
        self.engine.set_now(time);
        if self.engine.asked_before() == Some(number) {
            return self.answer_from_before(number, answer, time);
        }
        self.engine.answer(number, answer);
        self.note_wait(time);
        self.look();
    }

    /// Whether what is asked is asked at each start: who is signed in, and whether the agent may work
    /// in its folder.
    pub fn asks_at_start(&self) -> bool {
        let sign_in = |ask: &Ask| matches!(ask.kind, AskKind::SignIn { .. });
        self.chat().asks.first().is_some_and(sign_in)
            || self.chat().phase == Phase::Starting && self.engine.asked_before().is_none()
    }

    /// The answer to a question of before the restart goes out as a message; dismissed, the agent
    /// rests.
    fn answer_from_before(&mut self, number: u64, answer: Answer, time: u64) {
        let Some(ask) = self.chat().asks.iter().find(|ask| ask.number == number) else { return };
        let mut says = Vec::new();
        if let (AskKind::Questions(all), Answer::Questions(given)) = (&ask.kind, &answer) {
            if given.len() != all.len() || given.iter().all(Vec::is_empty) {
                return;
            }
            let given = all.iter().zip(given).filter(|(_, given)| !given.is_empty());
            says.extend(given.map(|(q, given)| (q.text.as_str(), given.join(", "))));
        }
        let text = words::answers(&says);
        let answers = !says.is_empty();
        self.engine.edit(Edit::Answered(number), None);
        self.note_wait(time);
        match answers {
            true => self.submit(Message::says(text), false, time),
            false => self.look(),
        }
    }

    /// Counts how long the turn stands still for the user.
    fn note_wait(&mut self, now: u64) {
        let asks = !self.chat().asks.is_empty();
        match (asks, self.asked) {
            (true, None) => self.asked = Some(now),
            (false, Some(from)) => {
                self.asked = None;
                self.engine.edit(Edit::Waited(now.saturating_sub(from)), None);
            }
            _ => {}
        }
    }

    /// The time goes on: a little past the plan's limit, what waited for that goes out.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.waits_for_models() {
            self.now = now;
            self.look();
            return !self.waits_for_models();
        }
        let until = self.chat().limit.as_ref().and_then(|l| l.until);
        let over = until.is_some_and(|at| at.saturating_add(MARGIN) <= now);
        if over {
            if self.held == Some(Hold::Failed) {
                self.held = None;
            }
            self.go_past_limit(now);
        }
        over
    }

    fn send(&mut self, mut message: Message) {
        // They were put to it before it was up, and only now it says that it takes none.
        if !message.images.is_empty() && !self.engine.takes_images() {
            message.images.clear();
            if !message.is_empty() {
                self.send(message);
            }
            let at = (self.now > 0).then_some(self.now);
            self.engine.edit(Edit::Warns(NO_PICTURES.into()), at);
            // Nothing of it went out: the next one may.
            return self.look();
        }
        // One that goes into a turn does not begin it.
        if self.chat().phase != Phase::Working {
            self.last = Some(message.clone());
        }
        let last = |talk: &Talk| talk.chat().thread.entries().last().map(|e| e.id);
        let was = last(self);
        let (text, images) = (message.whole(), message.images.clone());
        self.engine.send(Message { text, images, pasted: Vec::new() });
        // Of one that shows as read at once nothing more is to come.
        let waits = self.chat().thread.entries().last().is_some_and(|e| {
            Some(e.id) != was && matches!(e.kind, Kind::User { sent: Sent::Waiting, .. })
        });
        if waits {
            self.out.push(Out { message, at: self.now, kept: false });
        }
    }

    fn go_past_limit(&mut self, now: u64) {
        if self.chat().limit.is_some() {
            self.engine.edit(Edit::PastLimit, None);
        }
        if self.halt == Some(Outcome::Failed) {
            self.halt = None;
        }
        self.now = now;
        self.engine.set_now(now);
        self.look();
    }

    pub fn send_now(&mut self, id: u64, time: u64) {
        if let Some(message) = self.take(id) {
            self.submit(message, true, time);
        }
    }

    /// Takes a queued message out, to change it or to drop it.
    pub fn take(&mut self, id: u64) -> Option<Message> {
        let at = self.queue.iter().position(|q| q.id == id)?;
        Some(self.queue.remove(at).message)
    }

    /// Moves a queued message `by` places.
    pub fn shift(&mut self, id: u64, by: isize) {
        let Some(at) = self.queue.iter().position(|q| q.id == id) else { return };
        let to = at.saturating_add_signed(by).min(self.queue.len() - 1);
        let mut queued = self.queue.remove(at);
        // In front of one that goes by itself it goes too.
        queued.kept &= self.queue.get(to).is_none_or(|next| next.kept);
        self.queue.insert(to, queued);
    }

    /// Lets the queue go on after a stop or a failure, or tries again at a limit or signed out.
    pub fn go_on(&mut self, time: u64) {
        if self.chat().signed_out {
            self.engine.edit(Edit::SignedIn, None);
        }
        (self.held, self.halt) = (None, None);
        self.queue.iter_mut().for_each(|q| q.kept = false);
        self.go_past_limit(time);
    }

    pub fn interrupt(&mut self, time: u64) {
        self.engine.set_now(time);
        self.engine.interrupt();
    }

    pub fn exited(&mut self, why: &str, now: u64) {
        self.engine.set_now(now);
        self.engine.exited(why);
        self.settle();
    }

    fn look(&mut self) {
        if let Some((turn, outcome)) = last_end(self.chat())
            && turn > self.ended
        {
            self.ended = turn;
            // The message is this turn's alone: none of an earlier one goes out again.
            let last = self.last.take();
            // Nobody read it: it goes out again once the user is signed in. What the app says of a
            // restart is said anew by whoever has it go on.
            if outcome != Outcome::Done
                && self.chat().signed_out
                && let Some(message) = last
            {
                if words::is_told(&message.text) {
                    self.out.retain(|out| out.message != message);
                    return;
                }
                self.next += 1;
                self.out.retain(|out| out.message != message);
                self.queue.insert(0, Queued { id: self.next, message, kept: false });
                return;
            }
            self.halt = (outcome != Outcome::Done).then_some(outcome);
            // A stop to make room for the message in front is no stop of the queue.
            if outcome != Outcome::Done && self.flowing() > 0 && !self.jumps() {
                self.held = Some(outcome.into());
            }
        }
        let chat = self.chat();
        if chat.phase == Phase::Ready && chat.asks.is_empty() {
            if !self.chooses() {
                return;
            }
            if let Some(first) = self.opening.take() {
                return self.send(first);
            }
        }
        let chat = self.chat();
        if chat.phase == Phase::Ready
            && chat.asks.is_empty()
            && chat.limit.is_none()
            && !chat.signed_out
            && self.held.is_none()
            && self.flowing() > 0
        {
            let next = self.queue.remove(0);
            self.send(next.message);
        }
    }

    /// The agent is up, and what was chosen for it waits for the names of its models.
    pub fn waits_for_models(&self) -> bool {
        matches!(self.choice, Some((_, Some(_))))
    }

    /// Takes what was chosen before the start. `false`: the agent has not named its models yet.
    fn chooses(&mut self) -> bool {
        let Some((mut choice, since)) = self.choice.take() else { return true };
        let named = choice.model.is_some() || choice.effort.is_some();
        if named && self.chat().models.is_empty() {
            let since = since.unwrap_or(self.now);
            if self.now.saturating_sub(since) < NAMES {
                self.choice = Some((choice, Some(since)));
                return false;
            }
            (choice.model, choice.effort) = (None, None);
        }
        let used = self.chat().model_now().map(|m| m.id.clone());
        if let Some(model) = choice.model.filter(|model| used.as_ref() != Some(model)) {
            self.engine.set_model(&model);
        }
        if let Some(effort) = choice.effort.filter(|e| self.chat().effort.as_ref() != Some(e)) {
            self.engine.set_effort(&effort);
        }
        if let Some(mode) = choice.mode.filter(|mode| self.chat().mode.as_ref() != Some(mode)) {
            // The freest one is only ever a click's.
            if self.chat().modes.iter().any(|m| m.id == mode && !m.full) {
                self.engine.set_mode(&mode);
            }
        }
        true
    }

    /// The first message was meant for the turn that just ended.
    fn jumps(&self) -> bool {
        !self.engine.steers() && self.queue.first().is_some_and(|q| q.id == self.next)
    }
}

/// Whether `chat` has `message` as one of the user's since `at`, read or not.
fn shown(chat: &Chat, message: &Message, at: u64) -> bool {
    let text = cut(message.whole().trim());
    chat.thread.entries().iter().rev().any(|e| {
        matches!(&e.kind, Kind::User { text: said, .. } if *said == text)
            && e.at.is_some_and(|said| said >= at)
    })
}

fn last_end(chat: &Chat) -> Option<(u64, Outcome)> {
    chat.thread.turns().iter().rev().find_map(|t| t.outcome.map(|o| (t.id, o)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Limit;

    /// An agent that takes each message at once.
    #[derive(Default)]
    struct Fake {
        chat: Chat,
        got: Vec<String>,
        /// It takes no pictures.
        blind: bool,
    }

    impl Engine for Fake {
        fn chat(&self) -> &Chat {
            &self.chat
        }
        fn chat_mut(&mut self) -> &mut Chat {
            &mut self.chat
        }
        fn set_now(&mut self, _: u64) {}
        fn receive(&mut self, line: &str) {
            let outcome = match line {
                "stopped" => Outcome::Stopped,
                "failed" => Outcome::Failed,
                _ => Outcome::Done,
            };
            self.chat.thread.end(Some(2), outcome);
            self.chat.phase = Phase::Ready;
        }
        fn take_out(&mut self) -> Vec<String> {
            std::mem::take(&mut self.got)
        }
        fn send(&mut self, message: Message) {
            self.chat.thread.begin(Some(1));
            let sent = Sent::Waiting;
            let kind = Kind::User { text: message.text.clone(), images: Vec::new(), sent };
            self.chat.thread.push(Some(1), "", kind);
            self.chat.phase = Phase::Working;
            self.got.push(message.text);
        }
        fn takes_images(&self) -> bool {
            !self.blind
        }
        fn interrupt(&mut self) {}
        fn answer(&mut self, _: u64, _: Answer) {
            self.chat.asks.clear();
        }
        fn set_model(&mut self, id: &str) {
            self.chat.model = Some(id.to_owned());
            self.got.push(format!("model {id}"));
        }
        fn set_effort(&mut self, effort: &str) {
            self.got.push(format!("effort {effort}"));
        }
        fn set_mode(&mut self, _: &str) {}
        fn exited(&mut self, why: &str) {
            self.chat.over(None, why);
        }
    }

    /// WHEN a picture was sent before the agent was up, and that takes none, THEN the chat says so,
    /// the words go out, and so does what waits behind.
    #[test]
    fn a_picture_that_cannot_go_along_is_told() {
        let mut talk = Talk::new(Box::new(Fake { blind: true, ..Fake::default() }));
        let image =
            || crate::engine::Image { mime: "image/png".into(), base64: "".into(), path: None };
        let with = |text: &str| Message { images: vec![image()], ..says(text) };
        talk.submit(with(""), false, 1);
        talk.submit(with("look"), false, 1);
        talk.engine.chat_mut().phase = Phase::Ready;
        talk.receive("up", 2);
        assert_eq!(talk.engine.take_out(), ["look"]);
        let told = talk.chat().thread.entries().iter();
        let told =
            told.filter(|e| matches!(&e.kind, Kind::Notice { text, .. } if text == NO_PICTURES));
        assert_eq!(told.count(), 2);
    }

    /// WHEN an agent ends before it heard what it was to hear first THEN that is there for its next
    /// start, but for the word on a restart.
    #[test]
    fn what_was_not_heard_is_there_again() {
        let mut talk = Talk::new(Box::<Fake>::default());
        talk.open_with(says("You take over"), 1);
        assert_eq!(talk.take_opening(), Some(says("You take over")));
        assert_eq!(talk.take_opening(), None);
        talk.open_with(says(&format!("{} The app started again", words::MARK)), 1);
        assert_eq!(talk.take_opening(), None);
        let mut talk = Talk::new(up());
        talk.open_with(says("heard"), 1);
        assert_eq!(talk.take_opening(), None);
    }

    #[test]
    fn how_long_a_turn_waited_for_the_user_is_counted() {
        let mut talk = Talk::new(up());
        talk.submit(says("go"), false, 0);
        talk.engine.chat_mut().ask(None, crate::model::AskKind::Questions(Vec::new()));
        talk.note_wait(1_000);
        talk.note_wait(5_000);
        talk.answer(1, Answer::Dismiss, 9_000);
        assert_eq!(talk.chat().thread.turns()[0].waited, 8_000);
    }

    /// WHEN a turn ended well and one the agent began by itself then fails signed out THEN the
    /// message that was answered does not go out again.
    #[test]
    fn an_answered_message_never_goes_out_again() {
        let mut talk = Talk::new(up());
        talk.submit(says("done already"), false, 0);
        talk.receive("done", 1);
        talk.engine.chat_mut().thread.begin(Some(2));
        talk.engine.chat_mut().signed_out = true;
        talk.receive("failed", 3);
        assert_eq!(waits(&talk), Vec::<&str>::new());
        talk.go_on(4);
        talk.engine.take_out();
        talk.submit(says("unread"), false, 5);
        talk.engine.chat_mut().signed_out = true;
        talk.receive("failed", 6);
        assert_eq!(waits(&talk), ["unread"]);
    }

    /// WHEN a model was chosen for an agent before it started THEN it takes that first, and only
    /// then hears what it is told; one that names no models hears it all the same.
    #[test]
    fn what_was_chosen_before_the_start_comes_first() {
        let begins = || {
            let mut talk = Talk::new(up());
            let some = |text: &str| Some(text.to_owned());
            talk.begin_with(Choice { model: some("b"), effort: some("high"), mode: None });
            talk.open_with(says("go on"), 1_000);
            assert_eq!(talk.engine.take_out(), Vec::<String>::new());
            assert!(talk.waits_for_models());
            talk
        };
        let mut talk = begins();
        let model = |id: &str| crate::model::Model {
            id: id.into(),
            resolved: id.into(),
            name: id.into(),
            about: String::new(),
            efforts: vec!["high".into()],
        };
        // What the user writes meanwhile waits behind it.
        talk.submit(says("and this"), false, 1_500);
        assert!(!talk.free() && talk.engine.take_out().is_empty());
        talk.engine.chat_mut().models = vec![model("a"), model("b")];
        assert!(talk.tick(2_000));
        assert_eq!(talk.engine.take_out(), ["model b", "effort high", "go on"]);
        talk.receive("done", 3_000);
        assert_eq!(talk.engine.take_out(), ["and this"]);
        let mut talk = begins();
        assert!(!talk.tick(5_999));
        assert!(talk.tick(6_000));
        assert_eq!(talk.engine.take_out(), ["go on"]);
    }

    /// WHEN the app starts again THEN what waited stands behind what is written now until the user
    /// lets it go, and of what was sent only that waits which the conversation does not have.
    #[test]
    fn what_an_earlier_run_left_waits_for_the_user() {
        let mut talk = Talk::new(Box::new(Starting::default()));
        let out = vec![(9_000, says("read")), (9_000, says("unread"))];
        talk.restore(vec![says("later")], out);
        assert_eq!((waits(&talk), talk.held()), (vec!["later"], Some(Hold::Kept)));
        assert!(!talk.goes_on(), "a limit that is over does not let it go");
        // Where the folder is asked about first nobody knows what was read.
        talk.stand_in(Box::new(Starting::default()));
        assert_eq!(talk.unread().count(), 2);
        let mut again = up();
        for (at, text) in [(1_000, "unread"), (9_500, "read")] {
            again.chat.thread.begin(Some(at));
            let kind = Kind::User { text: text.into(), images: Vec::new(), sent: Sent::Read };
            again.chat.thread.push(Some(at), "", kind);
            again.chat.thread.end(Some(at), Outcome::Done);
        }
        talk.adopt(again);
        assert_eq!((waits(&talk), talk.unread().count()), (vec!["unread", "later"], 0));
        talk.receive("", 10_000);
        talk.submit(says("new"), false, 10_000);
        talk.submit(says("and"), false, 10_000);
        assert_eq!(waits(&talk), ["and", "unread", "later"]);
        talk.receive("done", 11_000);
        talk.receive("done", 12_000);
        assert_eq!(talk.engine.take_out(), ["new", "and"]);
        assert_eq!((waits(&talk), talk.held()), (vec!["unread", "later"], Some(Hold::Kept)));
        assert!(talk.free());
        talk.go_on(13_000);
        assert_eq!(talk.engine.take_out(), ["unread"]);
    }

    /// A chat that starts after a restart with the message `unread` sent at 9000 and one that waited,
    /// and an agent on its way up; `read`: its conversation has that message.
    fn restarted(read: bool) -> (Talk, Box<Fake>) {
        let mut talk = Talk::new(Box::new(Starting::default()));
        talk.restore(vec![says("later")], vec![(9_000, says("sent"))]);
        let mut slow = Box::<Fake>::default();
        if read {
            slow.chat.thread.begin(Some(9_100));
            let kind = Kind::User { text: "sent".into(), images: Vec::new(), sent: Sent::Read };
            slow.chat.thread.push(Some(9_100), "", kind);
            slow.chat.thread.end(Some(9_200), Outcome::Stopped);
        }
        (talk, slow)
    }

    /// WHEN an agent goes on after a restart THEN it hears that once it is up, and nothing twice:
    /// a message it had read is no new one, and what waited goes out behind.
    #[test]
    fn one_that_goes_on_hears_it_first_and_nothing_twice() {
        let (mut talk, slow) = restarted(true);
        assert!(!talk.goes_on(), "what is from before waits for the user");
        talk.come_back(Some(says("restarted")), 9_000, 20_000);
        talk.adopt(slow);
        // It has not said yet what it has read.
        assert_eq!((talk.unread().count(), waits(&talk)), (1, vec!["later"]));
        assert!(talk.engine.take_out().is_empty());
        talk.receive("up", 21_000);
        assert_eq!(talk.engine.take_out(), ["restarted"]);
        assert_eq!((waits(&talk), talk.held()), (vec!["later"], None));
        talk.receive("done", 22_000);
        assert_eq!(talk.engine.take_out(), ["later"]);
        assert!(!talk.stay());
    }

    /// WHEN the app went before the agent got the message its turn was to begin with THEN that goes
    /// out, and nothing of a turn that was cut off is said.
    #[test]
    fn a_message_that_never_arrived_goes_out_instead() {
        let (mut talk, slow) = restarted(false);
        talk.adopt(slow);
        talk.come_back(Some(says("restarted")), 9_500, 20_000);
        talk.receive("up", 21_000);
        assert_eq!(
            (talk.engine.take_out(), waits(&talk)),
            (vec!["sent".to_owned()], vec!["later"])
        );
        // One it was sent into a turn that ran goes behind the word on that turn.
        let (mut talk, slow) = restarted(false);
        talk.adopt(slow);
        talk.receive("up", 21_000);
        assert_eq!((waits(&talk), talk.held()), (vec!["sent", "later"], Some(Hold::Kept)));
        talk.come_back(Some(says("restarted")), 5_000, 22_000);
        assert_eq!(talk.engine.take_out(), ["restarted"]);
        talk.receive("done", 23_000);
        assert_eq!(talk.engine.take_out(), ["sent"]);
    }

    /// WHEN the app went again before the agent read the word on the restart THEN it hears one on the
    /// next, not both.
    #[test]
    fn a_word_that_never_arrived_is_said_anew() {
        let mut talk = Talk::new(Box::new(Starting::default()));
        let told = |n: &str| format!("{} {n}", words::MARK);
        talk.restore(vec![says("later")], vec![(9_000, says(&told("one")))]);
        // That word was what the turn began with.
        talk.come_back(Some(says(&told("two"))), 9_000, 20_000);
        talk.adopt(Box::<Fake>::default());
        talk.receive("up", 21_000);
        assert_eq!((talk.engine.take_out(), waits(&talk)), (vec![told("two")], vec!["later"]));
        // Where it is to wait for the user the old word is no message that waits.
        let mut talk = Talk::new(Box::new(Starting::default()));
        talk.restore(vec![says("later")], vec![(9_000, says(&told("one")))]);
        talk.adopt(up());
        assert_eq!(waits(&talk), ["later"]);
    }

    /// WHEN the user stops it while the word still waits for the agent's models THEN that never goes
    /// out, nor what waited behind it.
    #[test]
    fn a_word_that_waits_for_the_models_can_be_taken_back() {
        let (mut talk, slow) = restarted(true);
        talk.begin_with(Choice { model: Some("b".into()), effort: None, mode: None });
        let told = format!("{} one", words::MARK);
        talk.come_back(Some(says(&told)), 9_000, 20_000);
        talk.adopt(slow);
        talk.receive("up", 21_000);
        assert!(talk.waits_for_models() && talk.stay());
        assert!(talk.tick(30_000));
        assert!(talk.engine.take_out().is_empty());
        assert_eq!((waits(&talk), talk.held()), (vec!["later"], Some(Hold::Stopped)));
    }

    /// WHEN the user takes the word back, or writes first, THEN the agent does not go on by itself.
    #[test]
    fn the_user_comes_first_after_a_restart() {
        let (mut talk, slow) = restarted(true);
        talk.come_back(Some(says("restarted")), 9_000, 20_000);
        assert!(talk.stay());
        talk.adopt(slow);
        talk.receive("up", 21_000);
        assert!(talk.engine.take_out().is_empty());
        talk.submit(says("mine"), false, 22_000);
        talk.come_back(Some(says("restarted")), 9_000, 23_000);
        talk.receive("done", 24_000);
        assert_eq!(talk.engine.take_out(), ["mine"]);
        assert_eq!((waits(&talk), talk.held()), (vec!["later"], Some(Hold::Kept)));
    }

    /// WHEN an agent ends before it read a message THEN that waits with its pictures and what was
    /// pasted beside it.
    #[test]
    fn an_unread_message_comes_back_whole() {
        let image =
            crate::engine::Image { mime: "image/png".into(), base64: "aa".into(), path: None };
        let pasted = vec!["\n  a\nb\n".to_owned()];
        let message = Message { text: "look".into(), pasted, images: vec![image] };
        let mut talk = Talk::new(up());
        talk.submit(message.clone(), false, 0);
        assert_eq!(talk.engine.take_out(), ["look\n\n  a\nb"]);
        talk.pause();
        talk.adopt(up());
        assert_eq!(talk.queue()[0].message, message);
    }

    fn says(text: &str) -> Message {
        Message::says(text)
    }

    fn up() -> Box<Fake> {
        let mut fake = Box::<Fake>::default();
        fake.chat.phase = Phase::Ready;
        fake
    }

    fn waits(talk: &Talk) -> Vec<&str> {
        talk.queue().iter().map(|q| q.message.text.as_str()).collect()
    }

    #[test]
    fn what_waits_at_a_limit_goes_once_that_is_over() {
        let mut talk = Talk::new(up());
        talk.submit(says("a"), false, 0);
        talk.submit(says("b"), false, 0);
        talk.engine.chat_mut().limit = Some(Limit { until: Some(100) });
        talk.receive("failed", 1);
        assert!(!talk.free() && talk.goes_on());
        // Not at the reset itself: the service's clock may be behind.
        assert!(!talk.tick(99 + MARGIN));
        assert_eq!((talk.engine.take_out(), waits(&talk)), (vec!["a".to_owned()], vec!["b"]));
        assert!(talk.tick(100 + MARGIN));
        assert_eq!(talk.engine.take_out(), ["b"]);
    }

    #[test]
    fn after_a_stop_only_the_user_goes_on() {
        let mut talk = Talk::new(up());
        talk.submit(says("a"), false, 0);
        talk.receive("stopped", 1);
        talk.wait(says("from another agent"), 2);
        assert_eq!(waits(&talk), ["from another agent"]);
        // Not by a new start either.
        talk.pause();
        talk.adopt(up());
        talk.receive("", 3);
        assert!(talk.held().is_some());
        assert!(waits(&talk).contains(&"from another agent"));
        assert_eq!(talk.engine.take_out(), Vec::<String>::new());
        talk.go_on(4);
        assert_eq!(talk.engine.take_out().len(), 1);
    }

    #[test]
    fn a_message_nobody_read_waits_for_the_user_after_a_new_start() {
        let mut talk = Talk::new(up());
        talk.submit(says("unread"), false, 0);
        talk.pause();
        talk.adopt(up());
        talk.open_with(says("go on"), 1);
        assert_eq!(talk.engine.take_out(), ["go on"]);
        talk.receive("done", 2);
        assert_eq!((waits(&talk), talk.held()), (vec!["unread"], Some(Hold::Failed)));
        assert!(talk.engine.take_out().is_empty());
        // One that the conversation has already is no message anew.
        let mut read = up();
        read.chat.thread.begin(Some(1));
        let kind = Kind::User { text: "said".into(), images: Vec::new(), sent: Sent::Read };
        read.chat.thread.push(Some(1), "", kind);
        let mut talk = Talk::new(up());
        talk.submit(says("said"), false, 0);
        talk.pause();
        talk.adopt(read);
        assert!(talk.queue().is_empty());
    }

    /// WHEN the agent is signed out THEN a message waits, one it refused too, and both go out by
    /// themselves once the user is signed in.
    #[test]
    fn signed_out_the_messages_wait_for_the_sign_in() {
        let mut talk = Talk::new(up());
        talk.submit(says("a"), false, 0);
        talk.engine.chat_mut().signed_out = true;
        talk.receive("failed", 1);
        talk.submit(says("b"), false, 2);
        assert_eq!((waits(&talk), talk.held()), (vec!["a", "b"], None));
        assert_eq!(talk.engine.take_out(), ["a"]);
        talk.pause();
        talk.adopt(up());
        talk.receive("", 3);
        assert_eq!((talk.engine.take_out(), waits(&talk)), (vec!["a".to_owned()], vec!["b"]));
    }

    /// WHEN an agent that was told of a restart turns out to be signed out THEN that does not wait
    /// among the user's messages.
    #[test]
    fn signed_out_what_was_said_of_a_restart_does_not_wait() {
        let mut talk = Talk::new(up());
        talk.submit(says("[Trunkr restarted] Go on"), false, 0);
        talk.engine.chat_mut().signed_out = true;
        talk.receive("failed", 1);
        assert!(talk.queue().is_empty());
        assert_eq!(talk.unread().count(), 0);
    }

    /// WHEN one that is signed out is to go on after a restart THEN it hears that once it has started
    /// again, not before; and not at all where it is to rest after all.
    #[test]
    fn signed_out_it_hears_of_a_restart_with_its_next_start() {
        for rests in [false, true] {
            let mut talk = Talk::new(up());
            talk.engine.chat_mut().signed_out = true;
            talk.come_back(Some(says("[Trunkr restarted] Go on")), 0, 1);
            assert!(talk.engine.take_out().is_empty());
            assert!(!rests || talk.stay());
            talk.pause();
            talk.adopt(up());
            talk.receive("", 3);
            let told = talk.engine.take_out();
            assert_eq!(told.len(), usize::from(!rests), "{told:?}");
        }
    }

    /// An agent that ran on: it has read "go", and its turn ended as `end` says, or runs.
    fn alone(end: Option<&str>) -> Box<Fake> {
        let mut agent = up();
        agent.send(says("go"));
        end.into_iter().for_each(|end| agent.receive(end));
        agent.take_out();
        agent
    }

    fn left(queue: &[&str], flows: usize, out: &[(u64, &str)]) -> Unsent {
        let queue = queue.iter().map(|text| says(text)).collect();
        let out = out.iter().map(|&(at, text)| (at, says(text))).collect();
        Unsent { queue, flows, out, ..Unsent::default() }
    }

    /// WHEN the app closed while an agent worked and a message waited THEN that goes out once the turn
    /// is over, whether it ended meanwhile or after the next start; one from before that waits for the
    /// user still does.
    #[test]
    fn what_waited_goes_out_behind_a_turn_that_ran_on() {
        let mut talk = Talk::ran_on(alone(Some("done")), 50);
        talk.go_on_with(left(&["next", "old"], 1, &[]), 40, 60);
        assert_eq!(talk.engine.take_out(), ["next"]);
        assert_eq!((waits(&talk), talk.held()), (vec!["old"], Some(Hold::Kept)));

        let mut talk = Talk::ran_on(alone(None), 50);
        talk.go_on_with(left(&["next"], 1, &[]), 40, 60);
        assert!(talk.engine.take_out().is_empty(), "its turn still runs");
        talk.receive("done", 70);
        assert_eq!(talk.engine.take_out(), ["next"]);
    }

    /// WHEN that turn failed, or had been stopped THEN what waited stays for the user.
    #[test]
    fn what_waited_stays_behind_a_turn_that_failed_alone() {
        for (end, held) in [("failed", Hold::Failed), ("stopped", Hold::Stopped)] {
            let mut talk = Talk::ran_on(alone(Some(end)), 50);
            talk.go_on_with(left(&["next"], 1, &[]), 40, 60);
            assert!(talk.engine.take_out().is_empty(), "{end}");
            assert_eq!(talk.held(), Some(held));
        }
    }

    /// WHEN a stop or a failure holds the queue as the app is closed THEN none of it counts as going
    /// out by itself; behind a limit it does, and so does what waits for the turn that runs.
    #[test]
    fn what_a_stop_held_is_no_flow() {
        for end in ["stopped", "failed", "done"] {
            let mut talk = Talk::new(up());
            talk.submit(says("go"), false, 1);
            talk.submit(says("next"), false, 2);
            assert_eq!(talk.goes_out(), 1, "behind its turn");
            talk.receive(end, 3);
            assert_eq!((talk.goes_out(), talk.queue().len()), (0, usize::from(end != "done")));
        }
        let mut talk = Talk::new(up());
        talk.submit(says("go"), false, 1);
        talk.submit(says("next"), false, 2);
        talk.engine.chat_mut().limit = Some(crate::model::Limit { until: None });
        talk.receive("failed", 3);
        assert_eq!(talk.goes_out(), 1);
    }

    /// WHEN an agent did a lot after it had read a message THEN that still is none that waits.
    #[test]
    fn what_was_read_long_ago_does_not_wait() {
        let mut agent = alone(None);
        agent.chat.thread.push(
            Some(30),
            "",
            Kind::User { text: "read".into(), images: Vec::new(), sent: Sent::Read },
        );
        for _ in 0..LATE + 100 {
            let text = "a step".into();
            agent.chat.thread.push(Some(40), "", Kind::Text { text, open: false });
        }
        let mut talk = Talk::ran_on(agent, 50);
        talk.go_on_with(left(&["read"], 1, &[(30, "read")]), 20, 60);
        assert!(waits(&talk).is_empty() && talk.held().is_none(), "{:?}", waits(&talk));
    }

    /// WHEN the app went so suddenly that what it kept is older than what it sent THEN nothing goes
    /// out twice, and what the agent never got waits for the user.
    #[test]
    fn nothing_goes_out_twice_to_an_agent_that_ran_on() {
        // "go" was in the queue as that was kept, and went out just after.
        let mut agent = alone(None);
        agent.chat.thread.push(
            Some(45),
            "",
            Kind::User { text: "sent since".into(), images: Vec::new(), sent: Sent::Waiting },
        );
        let mut talk = Talk::ran_on(agent, 50);
        talk.go_on_with(left(&["sent since", "next"], 2, &[(1, "go"), (30, "never came")]), 40, 60);
        assert_eq!(waits(&talk), ["never came", "next"]);
        assert_eq!(talk.held(), Some(Hold::Failed));
        assert_eq!(talk.unread().map(|(_, m)| m.text.as_str()).collect::<Vec<_>>(), ["go"]);
    }

    #[test]
    fn an_answer_lets_the_queue_go_on() {
        let mut talk = Talk::new(up());
        let plan = crate::model::AskKind::Plan { text: String::new(), choices: Vec::new() };
        let number = talk.engine.chat_mut().ask(None, plan).unwrap();
        talk.submit(says("next"), false, 0);
        assert!(talk.engine.take_out().is_empty());
        talk.answer(number, Answer::Dismiss, 1);
        assert_eq!(talk.engine.take_out(), ["next"]);
    }
}
