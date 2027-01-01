//! What every agent's side of a conversation can do. An engine does no IO: lines go in with
//! [`Engine::receive`], lines to write come out with [`Engine::take_out`].

use std::sync::Arc;

use crate::model::{Answer, AskKind, Chat, Choice, Level, Phase, ToolKind};

/// A picture, as the agents take it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// `image/png` and the like.
    pub mime: String,
    pub base64: Arc<str>,
    /// Where it lies on this disk, for an agent that reads it itself.
    pub path: Option<String>,
}

/// What the user sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// Long texts pasted beside it: the agent reads them behind it.
    pub pasted: Vec<String>,
    pub images: Vec<Image>,
}

impl Message {
    pub fn says(text: impl Into<String>) -> Message {
        Message { text: text.into(), ..Message::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.whole().is_empty()
    }

    /// All its words, as the agent gets them. A pasted text keeps how its first line stands in.
    pub fn whole(&self) -> String {
        let pasted =
            self.pasted.iter().map(|text| text.trim_end().trim_start_matches(['\r', '\n']));
        let parts = std::iter::once(self.text.trim()).chain(pasted);
        parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
    }
}

/// Stands in while the agent starts: there is nothing yet to talk to.
#[derive(Default)]
pub struct Starting {
    chat: Chat,
    agreed: bool,
}

impl Starting {
    /// Between two programs: `chat` still shows, but nothing of it runs any more.
    pub fn over(mut chat: Chat) -> Starting {
        chat.over(None, "");
        chat.phase = Phase::Starting;
        (chat.signed_out, chat.limit) = (false, None);
        chat.revision += 1;
        Starting { chat, agreed: false }
    }

    /// Asks whether `agent` may work in `folder` before anything runs there: without a terminal the
    /// agent itself does not.
    pub fn ask_trust(&mut self, agent: &str, folder: &str) {
        let choice = |id: &str, label: &str, allows| Choice {
            id: id.into(),
            label: label.into(),
            about: None,
            allows,
        };
        let kind = AskKind::Permission {
            kind: ToolKind::Other,
            title: "Do you trust this folder?".into(),
            what: folder.to_owned(),
            reason: Some(format!(
                "{agent} can read, change and run files here, and the folder's own settings and \
                 hooks apply."
            )),
            changes: Vec::new(),
            choices: vec![choice(YES, "Trust folder", true), choice(NO, "Not now", false)],
            words: false,
        };
        self.chat.asks.clear();
        self.chat.ask(None, kind);
        self.chat.revision += 1;
    }
}

const YES: &str = "yes";
const NO: &str = "no";

impl Engine for Starting {
    fn chat(&self) -> &Chat {
        &self.chat
    }
    fn chat_mut(&mut self) -> &mut Chat {
        &mut self.chat
    }
    fn set_now(&mut self, _: u64) {}
    fn receive(&mut self, _: &str) {}
    fn take_out(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn send(&mut self, _: Message) {}
    fn interrupt(&mut self) {}
    fn answer(&mut self, number: u64, answer: Answer) {
        if self.chat.asks.first().is_none_or(|a| a.number != number) {
            return;
        }
        self.chat.asks.clear();
        self.chat.revision += 1;
        match answer {
            Answer::Choice { id, .. } if id == YES => self.agreed = true,
            _ => self.exited("The folder is not trusted"),
        }
    }
    fn agreed(&mut self) -> bool {
        std::mem::take(&mut self.agreed)
    }
    // What is picked meanwhile shows at once; the agent takes it as it comes up.
    fn set_model(&mut self, id: &str) {
        if self.chat.models.iter().any(|m| m.id == id) {
            crate::offer::take_model(&mut self.chat, id);
            self.chat.revision += 1;
        }
    }
    fn set_effort(&mut self, effort: &str) {
        if self.chat.model_now().is_some_and(|m| m.efforts.iter().any(|e| e == effort)) {
            self.chat.effort = Some(effort.to_owned());
            self.chat.revision += 1;
        }
    }
    fn set_mode(&mut self, id: &str) {
        if self.chat.modes.iter().any(|m| m.id == id && !m.full) {
            self.chat.mode = Some(id.to_owned());
            self.chat.revision += 1;
        }
    }
    fn exited(&mut self, why: &str) {
        self.chat.over(None, why);
        self.chat.revision += 1;
    }
}

/// What the app changes in a conversation without the agent hearing of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// The question from before the start was answered: it goes ([`Engine::asked_before`]).
    Answered(u64),
    /// The turn stood still for the user, for so many ms.
    Waited(u64),
    /// A line that warns.
    Warns(String),
    /// The plan's limit is over.
    PastLimit,
    /// The user says that they are signed in again.
    SignedIn,
}

impl Edit {
    fn apply(self, chat: &mut Chat, at: Option<u64>) {
        match self {
            Edit::Answered(number) => {
                chat.asks.retain(|ask| ask.number != number);
                chat.revision += 1;
            }
            Edit::Waited(ms) => chat.thread.waited(ms),
            Edit::Warns(text) => {
                chat.notice(at, &text, Level::Warning);
                chat.revision += 1;
            }
            Edit::PastLimit => {
                if chat.limit.take().is_some() {
                    chat.revision += 1;
                }
            }
            Edit::SignedIn => chat.signed_out = false,
        }
    }
}

/// All that changes an engine but the agent's own lines, for who writes it down
/// ([`crate::record`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    Send {
        message: Message,
        id: String,
    },
    Interrupt,
    Answer(u64, Answer),
    Model(String),
    Effort(String),
    Mode(String),
    StopTask(String),
    Refresh,
    /// What, and when, where that shows.
    Edit(Edit, Option<u64>),
}

/// What there is to write to the agent, and what the next app has to know of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Empty where nobody goes on with the program.
    pub note: String,
    pub lines: Vec<String>,
    /// The agent's lines, by number, that need not be kept.
    pub forget: Vec<u64>,
}

/// A name for a message, which the agent says back once it read it.
pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub trait Engine: Send {
    fn chat(&self) -> &Chat;
    fn chat_mut(&mut self) -> &mut Chat;
    /// The time (Unix ms) of what comes next.
    fn set_now(&mut self, now: u64);
    /// The next line is the `n`th the agent said.
    fn hears(&mut self, _n: u64) {}
    /// One line from the agent.
    fn receive(&mut self, line: &str);
    /// The lines to write to it, in order.
    fn take_out(&mut self) -> Vec<String>;
    /// The same with what there is to know of them. `None`: nothing was done.
    fn take_done(&mut self) -> Option<Done> {
        let lines = self.take_out();
        (!lines.is_empty()).then(|| Done { lines, ..Done::default() })
    }
    /// Sends `message` now: as a new turn, or into the one that runs.
    fn send(&mut self, message: Message);
    /// The same under a name of the caller's, where the agent says back which it read.
    fn send_as(&mut self, message: Message, _id: String) {
        self.send(message);
    }
    /// Whether a message can go into a turn that runs.
    fn steers(&self) -> bool {
        true
    }
    fn takes_images(&self) -> bool {
        true
    }
    fn interrupt(&mut self);
    /// Answers question `number` while it is still open; an answer it does not offer does nothing.
    fn answer(&mut self, number: u64, answer: Answer);
    /// The question that stood open when its last program ended: nobody waits for an answer to it,
    /// so that goes out as a message.
    fn asked_before(&self) -> Option<u64> {
        None
    }
    fn set_model(&mut self, id: &str);
    fn set_effort(&mut self, _effort: &str) {}
    fn set_mode(&mut self, id: &str);
    fn stop_task(&mut self, _id: &str) {}
    /// Asks for what command `id` has written so far.
    fn read_task(&mut self, _id: &str) {}
    /// Shows what agent `id` of workflow `flow` did, as its file `past` has it.
    fn read_step(&mut self, _flow: &str, _id: &str, _past: &crate::history::Past) {}
    /// Looks again at what only shows when asked for (the context's fill, the plan's use).
    fn refresh(&mut self) {}
    /// Changes what shows at `at`, and the agent hears nothing of it.
    fn edit(&mut self, edit: Edit, at: Option<u64>) {
        edit.apply(self.chat_mut(), at);
    }
    /// The user just agreed to what was asked before the start ([`Starting::ask_trust`]).
    fn agreed(&mut self) -> bool {
        false
    }
    /// The agent's process ended, and why.
    fn exited(&mut self, why: &str);
}
