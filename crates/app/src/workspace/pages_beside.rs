//! What a chat knows of the panes beside it: which pages are open there. Its foot of such a page
//! says so instead of offering to open it.

use gpui::Context;
use trunkr_core::layout::PaneId;

use super::Workspace;

impl Workspace {
    /// Before the panes are drawn: each chat among them hears what the browser panes show, and every
    /// one whether it is among them.
    pub(super) fn tell_pages_beside(&self, drawn: &[PaneId], cx: &mut Context<Self>) {
        for (id, chat) in &self.chats {
            let away = !drawn.contains(id) && !self.detached.panes.contains_key(id);
            if chat.read(cx).is_away() != away {
                chat.update(cx, |chat, cx| chat.set_away(away, cx));
            }
        }
        let chats: Vec<_> = drawn.iter().filter_map(|id| self.chats.get(id)).collect();
        if chats.is_empty() {
            return;
        }
        let views = drawn.iter().filter_map(|id| self.browser_view_of(*id));
        let urls: Vec<String> = views.map(|view| view.read(cx).url().to_owned()).collect();
        for chat in chats {
            chat.update(cx, |chat, cx| chat.hear_beside(&urls, cx));
        }
    }
}
