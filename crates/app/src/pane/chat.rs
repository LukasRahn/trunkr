//! A pane whose agent shows as a chat ([`crate::chat_pane`]) in place of its terminal. To all the
//! rest it stays the pane it is: its state, its keys, its zoom and what is dropped on it go through
//! the same calls and events. Its terminal runs nothing meanwhile.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Context, Entity, Focusable, Subscription, Window};

use super::{PaneEvent, TerminalView};
use crate::chat_pane::{ChatEvent, ChatView};

/// What of the chat is asked for where nothing can be read.
#[derive(Default)]
pub(crate) struct Face {
    pub runs: Cell<bool>,
    /// Its agent runs on when the app ends.
    pub outlives: Cell<bool>,
    /// Its agent runs and is at nothing.
    pub rests: Cell<bool>,
    /// Words of the user's wait in its field.
    pub draft: Cell<bool>,
    /// The same, or messages wait in its queue.
    pub unsent: Cell<bool>,
    /// The line under the pane says that its plan's limit is reached: the chat does not say it too.
    pub limit: Cell<bool>,
}

pub(super) struct Shown {
    pub view: Entity<ChatView>,
    pub face: Rc<Face>,
    _events: Subscription,
}

/// How a file the agent named opens, but for the Files tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileWay {
    /// With the system's app for it.
    System,
    /// In its folder.
    Show,
}

/// Where a page opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebWay {
    /// In a browser pane of this app.
    Here,
    /// In the user's browser.
    System,
}

/// Where a page of an answer opens: its file, which the chat knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageWay {
    /// In a browser pane beside the chat.
    Beside,
    /// In the user's browser.
    Browser,
    /// In its folder.
    Folder,
    /// As a file of the user's.
    Save(crate::page_files_out::SaveAs),
    /// As a picture on the clipboard.
    Copy,
    /// Kept for good, or not any more.
    Keep(bool),
    /// The list of all of them.
    All,
}

/// What a chat asks its workspace for.
#[derive(Clone, Debug)]
pub enum ChatAsks {
    Open {
        path: String,
        line: Option<u32>,
    },
    File(String, FileWay),
    Web(String, WebWay),
    Page(std::path::PathBuf, PageWay),
    /// A terminal beside it, in its folder, with these words typed into it and not sent.
    Terminal(Option<String>),
    /// What is not committed here.
    Git,
    /// Another pane beside it or under it.
    Split(trunkr_core::layout::Dir),
    /// Another agent takes over in a chat beside it, with the model chosen for it.
    HandTo(&'static trunkr_core::agents::AgentDef, Option<trunkr_chat::offer::Choice>),
    /// What agent `id` of the workflow `flow` has written.
    Step {
        flow: String,
        id: String,
    },
    /// The saved prompts, to pick one for the field.
    Prompts,
    /// The saved prompt with this id goes into the field.
    Prompt(String),
    /// These words become a saved prompt, once the user named it.
    SavePrompt(String),
    /// The conversations there were: one of them goes on here.
    Earlier,
    /// Start the agent again, with its conversation.
    Restart,
    /// It was at work when the app went, and is not to go on after all.
    Rest,
    /// Start it again with Full access, which the user turned on.
    FullAccess,
    /// Go on with the same conversation in the terminal.
    AsTerminal,
    /// Sign in to the agent, on the pane's account.
    SignIn,
    /// The user trusts the folder: the agent may start in it.
    Trusted,
}

impl TerminalView {
    /// Shows `chat` in place of the terminal, which has the pane's keys from now on.
    pub(crate) fn show_chat(&mut self, chat: Entity<ChatView>, cx: &mut Context<Self>) {
        let events = cx.subscribe(&chat, |this, _, event, cx| match event {
            ChatEvent::Status(info) => this.set_status(info.as_ref().clone(), cx),
            ChatEvent::Typed => cx.emit(PaneEvent::Typed),
            ChatEvent::Prompted => cx.emit(PaneEvent::Prompted),
            ChatEvent::Looked => cx.emit(PaneEvent::Looked),
            ChatEvent::Zoom(intent) => cx.emit(PaneEvent::Zoom(*intent)),
            ChatEvent::Copied => {
                cx.emit(PaneEvent::Hint { text: "Copied".into(), refused: false });
            }
            ChatEvent::Unsent | ChatEvent::Picked => {}
            ChatEvent::Asks(asks) => cx.emit(PaneEvent::Chat(asks.clone())),
        });
        self.focus = chat.focus_handle(cx);
        let (face, size) = (chat.read(cx).face(), self.font_size);
        chat.update(cx, |chat, cx| chat.set_font_size(size, cx));
        self.chat = Some(Shown { view: chat, face, _events: events });
        cx.notify();
    }

    /// The chat this pane shows.
    pub(crate) fn chat(&self) -> Option<&Entity<ChatView>> {
        self.chat.as_ref().map(|shown| &shown.view)
    }

    /// Whether the chat's agent runs; `None`: the pane is a terminal.
    pub(super) fn chat_runs(&self) -> Option<bool> {
        self.chat.as_ref().map(|shown| shown.face.runs.get())
    }

    /// Whether the pane shows a chat whose agent runs and is at nothing.
    pub(crate) fn chat_rests(&self) -> bool {
        self.chat.as_ref().is_some_and(|shown| shown.face.rests.get())
    }

    /// What of the pane goes to its chat, if it shows one.
    pub(super) fn in_chat(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut ChatView, &mut Window, &mut Context<ChatView>),
    ) -> bool {
        let Some(chat) = self.chat().cloned() else { return false };
        chat.update(cx, |chat, cx| go(chat, window, cx));
        true
    }
}
