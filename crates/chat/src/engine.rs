//! What every agent's side of a conversation can do. An engine does no IO: lines go in with
//! [`Engine::receive`], lines to write come out with [`Engine::take_out`].

use std::sync::Arc;

use crate::model::{Answer, AskKind, Chat, Choice, Phase, ToolKind};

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

pub trait Engine: Send {
    fn chat(&self) -> &Chat;
    fn chat_mut(&mut self) -> &mut Chat;
    /// The time (Unix ms) of what comes next.
    fn set_now(&mut self, now: u64);
    /// One line from the agent.
    fn receive(&mut self, line: &str);
    /// The lines to write to it, in order.
    fn take_out(&mut self) -> Vec<String>;
    /// Sends `message` now: as a new turn, or into the one that runs.
    fn send(&mut self, message: Message);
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
    /// The user just agreed to what was asked before the start ([`Starting::ask_trust`]).
    fn agreed(&mut self) -> bool {
        false
    }
    /// The agent's process ended, and why.
    fn exited(&mut self, why: &str);
}
