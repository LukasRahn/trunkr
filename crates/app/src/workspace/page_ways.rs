//! From a page an agent wrote to the pane its conversation is in: where words about the page go, and
//! where its answer stands.

use gpui::App;
use trunkr_chat::pages::Page;
use trunkr_core::layout::PaneId;
use trunkr_pulse::agent_session::Thread;

use super::Workspace;

impl Workspace {
    /// The pane with the conversation `page` is from, a chat's before a terminal's. `None`: no pane
    /// has it now, or nobody knows it.
    #[allow(dead_code, reason = "for the page beside and the list of all pages")]
    pub(super) fn home_of_page(&self, page: &Page, cx: &App) -> Option<PaneId> {
        let talk = page.conversation.as_deref()?;
        let mut chats = self.chats.iter();
        let chat = chats.find(|(_, chat)| {
            let chat = chat.read(cx);
            chat.agent().id == page.agent && chat.talk_id() == Some(talk)
        });
        let chat = chat.map(|(id, _)| *id).filter(|id| self.chat_in(*id, cx).is_some());
        chat.or_else(|| self.pane_in_talk(&Thread::recorded(&page.agent, talk)?))
    }
}
