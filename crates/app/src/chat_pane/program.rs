//! The program behind a chat: a child of the app, which ends with it, or one in a holder, which runs
//! on without it ([`crate::holders`]).

use std::collections::VecDeque;

use trunkr_chat::engine::{Done, Engine};
use trunkr_chat::record::Recorder;
use trunkr_core::clock::epoch_now_ms;
use trunkr_holder::journal::Entry as Said;
use trunkr_process::{Gone, Io, Running};

use crate::holders::chat::HeldChat;

pub(crate) enum Program {
    Own(Running),
    Held(Box<HeldChat>),
}

impl From<Running> for Program {
    fn from(running: Running) -> Program {
        Program::Own(running)
    }
}

impl Program {
    pub(crate) fn pid(&self) -> u32 {
        match self {
            Program::Own(running) => running.pid(),
            Program::Held(held) => held.pid(),
        }
    }

    pub(crate) fn gone(&self) -> Gone {
        match self {
            Program::Own(running) => running.gone(),
            Program::Held(held) => held.gone(),
        }
    }

    /// `engine` as this program needs it: what is done to one that runs on is written down.
    pub(super) fn with(&self, engine: Box<dyn Engine>) -> Box<dyn Engine> {
        match self {
            Program::Own(_) => engine,
            Program::Held(_) => Box::new(Recorder::new(engine)),
        }
    }

    pub(super) fn does(&self, done: Done) {
        match self {
            Program::Own(running) => done.lines.into_iter().for_each(|line| running.send(line)),
            Program::Held(held) => held.does(done),
        }
    }

    /// Whether it runs on without the app, and the next start can go on with it.
    pub(super) fn outlives(&self) -> bool {
        matches!(self, Program::Held(held) if held.goes_on())
    }

    pub(super) fn says(&mut self) -> Says {
        match self {
            Program::Own(running) => Says::Own(running.events.clone()),
            Program::Held(held) => {
                let first = std::mem::take(&mut held.first).into();
                Says::Held { first, more: held.says.clone(), over: false }
            }
        }
    }
}

/// What a program says, one after the other, and that it ended.
pub(super) enum Says {
    Own(async_channel::Receiver<Io>),
    Held { first: VecDeque<Said>, more: async_channel::Receiver<Said>, over: bool },
}

impl Says {
    /// `None`: nothing more comes.
    pub(super) async fn next(&mut self) -> Option<Said> {
        match self {
            Says::Own(events) => events.recv().await.ok().map(of_own),
            Says::Held { first, more, over } => {
                if *over {
                    return None;
                }
                let said = match first.pop_front() {
                    Some(said) => said,
                    // The holder went without a word, and the agent with it.
                    None => more.recv().await.unwrap_or_else(|_| Said::Ended {
                        at: epoch_now_ms(),
                        why: "What ran it has ended".into(),
                    }),
                };
                *over = matches!(said, Said::Ended { .. });
                Some(said)
            }
        }
    }

    /// The next one, if it is there already.
    pub(super) fn waiting(&mut self) -> Option<Said> {
        match self {
            Says::Own(events) => events.try_recv().ok().map(of_own),
            Says::Held { over: true, .. } => None,
            Says::Held { first, more, over } => {
                let said = first.pop_front().or_else(|| more.try_recv().ok())?;
                *over = matches!(said, Said::Ended { .. });
                Some(said)
            }
        }
    }
}

fn of_own(io: Io) -> Said {
    let at = epoch_now_ms();
    match io {
        Io::Line(text) => Said::Line { n: 0, at, text },
        Io::Exited(why) => Said::Ended { at, why },
    }
}
