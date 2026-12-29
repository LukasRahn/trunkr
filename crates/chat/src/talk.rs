//! A conversation with its queue: what the user writes while the agent works waits here, in the
//! app, until the turn is over, so it can still be changed. After a stop or a failure it waits for
//! the user's word: the next message may no longer fit.

use crate::engine::{Engine, Message, Starting};
use crate::model::{Answer, Chat, Kind, Outcome, Phase, Sent};
use crate::offer::Choice;

/// How long an agent that is up may take to name its models, in milliseconds.
const NAMES: u64 = 5000;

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
            asked: None,
        }
    }

    /// The agent is up: `engine` talks to it from now on, and the queue stays. A message the last
    /// one never read waits in it again, for the user's word.
    pub fn adopt(&mut self, engine: Box<dyn Engine>) {
        let said = |chat: &Chat, all: bool| -> Vec<String> {
            let of = chat.thread.entries().iter().filter_map(|e| match &e.kind {
                Kind::User { text, sent, .. } if all || *sent != Sent::Read => Some(text.clone()),
                _ => None,
            });
            of.collect()
        };
        let known = said(engine.chat(), true);
        let waits = |text: &String| self.queue.iter().any(|q| q.message.text == *text);
        let lost = said(self.chat(), false).into_iter();
        let lost = lost.filter(|text| !known.contains(text) && !waits(text));
        let lost: Vec<String> = lost.filter(|text| !text.trim().is_empty()).collect();
        self.ended = last_end(engine.chat()).map_or(0, |(turn, _)| turn);
        self.engine = engine;
        if !lost.is_empty() {
            self.held = Some(Outcome::Failed);
        }
        for text in lost.into_iter().rev() {
            self.next += 1;
            let message = Message { text, images: Vec::new() };
            self.queue.insert(0, Queued { id: self.next, message });
        }
    }

    /// The agent takes `choice` before it hears anything.
    pub fn begin_with(&mut self, choice: Choice) {
        self.choice = Some((choice, None));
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
        if chat.limit.is_some() && self.held == Some(Outcome::Failed) {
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

    pub fn held(&self) -> Option<Outcome> {
        self.held.filter(|_| !self.queue.is_empty())
    }

    /// Reads one line and lets the queue go on where a turn ended with it.
    pub fn receive(&mut self, line: &str, now: u64) {
        self.now = now;
        self.engine.set_now(now);
        self.engine.receive(line);
        self.note_wait(now);
        self.look();
    }

    /// Sends `message`, or queues it while the agent is not free. `now`: into the turn that runs.
    pub fn submit(&mut self, message: Message, now: bool, time: u64) {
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
            && self.queue.is_empty()
    }

    /// What was chosen or meant for its start still comes first.
    fn begins(&self) -> bool {
        self.choice.is_some() || self.opening.is_some()
    }

    /// A text that is not the user's own: it goes at once, or waits like the rest.
    pub fn wait(&mut self, message: Message, time: u64) {
        self.next += 1;
        self.queue.push(Queued { id: self.next, message });
        self.held = self.held.or(self.halt);
        self.engine.set_now(time);
        self.look();
    }

    pub fn answer(&mut self, number: u64, answer: Answer, time: u64) {
        self.engine.set_now(time);
        self.engine.answer(number, answer);
        self.note_wait(time);
        self.look();
    }

    /// Counts how long the turn stands still for the user.
    fn note_wait(&mut self, now: u64) {
        let asks = !self.chat().asks.is_empty();
        match (asks, self.asked) {
            (true, None) => self.asked = Some(now),
            (false, Some(from)) => {
                self.asked = None;
                self.engine.chat_mut().thread.waited(now.saturating_sub(from));
            }
            _ => {}
        }
    }

    /// The time goes on: past the plan's limit, what waited for that goes out.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.waits_for_models() {
            self.now = now;
            self.look();
            return !self.waits_for_models();
        }
        let over = self.chat().limit.as_ref().and_then(|l| l.until).is_some_and(|at| at <= now);
        if over {
            if self.held == Some(Outcome::Failed) {
                self.held = None;
            }
            self.go_past_limit(now);
        }
        over
    }

    fn send(&mut self, message: Message) {
        // One that goes into a turn does not begin it.
        if self.chat().phase != Phase::Working {
            self.last = Some(message.clone());
        }
        self.engine.send(message);
    }

    fn go_past_limit(&mut self, now: u64) {
        let chat = self.engine.chat_mut();
        if chat.limit.take().is_some() {
            chat.revision += 1;
        }
        if self.halt == Some(Outcome::Failed) {
            self.halt = None;
        }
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
        let queued = self.queue.remove(at);
        self.queue.insert(to, queued);
    }

    /// Lets the queue go on after a stop or a failure, or tries again at a limit or signed out.
    pub fn go_on(&mut self, time: u64) {
        self.engine.chat_mut().signed_out = false;
        (self.held, self.halt) = (None, None);
        self.go_past_limit(time);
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
            // The message is this turn's alone: none of an earlier one goes out again.
            let last = self.last.take();
            // Nobody read it: it goes out again once the user is signed in.
            if outcome != Outcome::Done
                && self.chat().signed_out
                && let Some(message) = last
            {
                self.next += 1;
                self.queue.insert(0, Queued { id: self.next, message });
                return;
            }
            self.halt = (outcome != Outcome::Done).then_some(outcome);
            // A stop to make room for the message in front is no stop of the queue.
            if outcome != Outcome::Done && !self.queue.is_empty() && !self.jumps() {
                self.held = Some(outcome);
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
            && !self.queue.is_empty()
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
        let Some((choice, since)) = self.choice.take() else { return true };
        if self.chat().models.is_empty() {
            let since = since.unwrap_or(self.now);
            let waits = self.now.saturating_sub(since) < NAMES;
            self.choice = waits.then_some((choice, Some(since)));
            return !waits;
        }
        let used = self.chat().model_now().map(|m| m.id.clone());
        if let Some(model) = choice.model.filter(|model| used.as_ref() != Some(model)) {
            self.engine.set_model(&model);
        }
        if let Some(effort) = choice.effort.filter(|e| self.chat().effort.as_ref() != Some(e)) {
            self.engine.set_effort(&effort);
        }
        true
    }

    /// The first message was meant for the turn that just ended.
    fn jumps(&self) -> bool {
        !self.engine.steers() && self.queue.first().is_some_and(|q| q.id == self.next)
    }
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
            talk.begin_with(Choice { model: some("b"), effort: some("high") });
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

    fn says(text: &str) -> Message {
        Message { text: text.into(), images: Vec::new() }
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
        assert!(!talk.free());
        assert!(!talk.tick(99));
        assert_eq!((talk.engine.take_out(), waits(&talk)), (vec!["a".to_owned()], vec!["b"]));
        assert!(talk.tick(100));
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
        assert_eq!((waits(&talk), talk.held()), (vec!["unread"], Some(Outcome::Failed)));
        assert!(talk.engine.take_out().is_empty());
        // One that the conversation has already is no message anew.
        let mut read = up();
        read.send(says("said"));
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
