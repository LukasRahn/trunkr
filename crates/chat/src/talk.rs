//! A conversation with its queue: what the user writes while the agent works waits here, in the
//! app, until the turn is over, so it can still be changed. After a stop or a failure it waits for
//! the user's word: the next message may no longer fit.

use crate::engine::{Engine, Message, Starting};
use crate::model::{Chat, Outcome, Phase};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queued {
    pub id: u64,
    pub message: Message,
}

pub struct Talk {
    pub engine: Box<dyn Engine>,
    queue: Vec<Queued>,
    next: u64,
    /// The queue waits for the user, and why.
    held: Option<Outcome>,
    /// The last turn whose end was seen.
    ended: u64,
}

impl Talk {
    pub fn new(engine: Box<dyn Engine>) -> Talk {
        let ended = last_end(engine.chat()).map_or(0, |(turn, _)| turn);
        Talk { engine, queue: Vec::new(), next: 0, held: None, ended }
    }

    /// The agent is up: `engine` talks to it from now on, and the queue stays.
    pub fn adopt(&mut self, engine: Box<dyn Engine>) {
        self.ended = last_end(engine.chat()).map_or(0, |(turn, _)| turn);
        self.engine = engine;
        self.held = None;
    }

    /// The agent goes and starts again: what was said still shows, and the queue stays.
    pub fn pause(&mut self) {
        let chat = self.engine.chat().clone();
        self.engine = Box::new(Starting::over(chat));
    }

    pub fn chat(&self) -> &Chat {
        self.engine.chat()
    }

    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }

    pub fn held(&self) -> Option<Outcome> {
        self.held.filter(|_| !self.queue.is_empty())
    }

    /// Reads one line and lets the queue go on where a turn ended with it.
    pub fn receive(&mut self, line: &str, now: u64) {
        self.engine.set_now(now);
        self.engine.receive(line);
        self.look();
    }

    /// Sends `message`, or queues it while the agent is not free. `now`: into the turn that runs.
    pub fn submit(&mut self, message: Message, now: bool, time: u64) {
        self.engine.set_now(time);
        let phase = &self.chat().phase;
        let free = *phase == Phase::Ready && self.chat().asks.is_empty();
        if free || (now && *phase == Phase::Working && self.engine.steers()) {
            // What the user writes now goes before what waits; that goes on behind it.
            self.held = None;
            return self.engine.send(message);
        }
        self.next += 1;
        let queued = Queued { id: self.next, message };
        if now {
            // It cannot go into the turn: then it is the next one, and the turn is stopped.
            self.queue.insert(0, queued);
            self.interrupt(time);
        } else {
            self.queue.push(queued);
        }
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
        let queued = self.queue.remove(at);
        self.queue.insert(to, queued);
    }

    /// Lets the queue go on after a stop or a failure.
    pub fn go_on(&mut self, time: u64) {
        self.held = None;
        self.engine.set_now(time);
        self.look();
    }

    pub fn interrupt(&mut self, time: u64) {
        self.engine.set_now(time);
        self.engine.interrupt();
    }

    pub fn exited(&mut self, why: &str, now: u64) {
        self.engine.set_now(now);
        self.engine.exited(why);
    }

    fn look(&mut self) {
        if let Some((turn, outcome)) = last_end(self.chat())
            && turn > self.ended
        {
            self.ended = turn;
            // A stop to make room for the message in front is no stop of the queue.
            if outcome != Outcome::Done && !self.queue.is_empty() && !self.jumps() {
                self.held = Some(outcome);
            }
        }
        let chat = self.chat();
        if chat.phase == Phase::Ready
            && chat.asks.is_empty()
            && chat.limit.is_none()
            && !chat.signed_out
            && self.held.is_none()
            && !self.queue.is_empty()
        {
            let next = self.queue.remove(0);
            self.engine.send(next.message);
        }
    }

    /// The first message was meant for the turn that just ended.
    fn jumps(&self) -> bool {
        !self.engine.steers() && self.queue.first().is_some_and(|q| q.id == self.next)
    }
}

fn last_end(chat: &Chat) -> Option<(u64, Outcome)> {
    chat.thread.turns().iter().rev().find_map(|t| t.outcome.map(|o| (t.id, o)))
}
