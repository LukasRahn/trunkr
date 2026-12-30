//! What the user selected in a terminal, quoted into the prompt of an agent of its checkout ("To
//! agent" in the terminal's menu), or of the one that wrote it there ("Reply"). The user goes on
//! writing behind it and sends it.

use gpui::{App, Context, Window};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::sftp::visible_name;
use trunkr_core::term_quote;

use super::Workspace;
use super::send::Put;
use crate::pane::menu::Agents;

impl Workspace {
    /// Who can take a quote from pane `id`: the agent that runs in it, and the others of its
    /// checkout.
    pub(super) fn quote_targets(&self, id: PaneId, cx: &App) -> Agents {
        let own = self.runs_agent(id, cx).then_some(id);
        let (others, first) = self.agents_near(id, |agent| agent != id, cx);
        Agents { own, others, first }
    }

    /// `text` of the terminal in pane `from` into the prompt of the agent in `to`, which comes to
    /// the front with the keys and the cursor below the quote, where a line break can be typed.
    pub(super) fn quote_to(
        &mut self,
        from: PaneId,
        to: PaneId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = (from != to).then(|| visible_name(&self.pane_label(from, cx)));
        let Some(quote) = term_quote::quote(text, name.as_deref()) else { return };
        // What the user has typed there stays a line of its own.
        let draft = self.panes.get(&to).is_some_and(|pane| pane.view.read(cx).has_draft());
        let put = if draft { Put::Below } else { Put::Insert };
        if let Err(why) = self.deliver(to, &quote, put, window, cx) {
            return trunkr_ui::flash_refused(window, cx, why);
        }
        let Some(view) = self.panes.get(&to).map(|pane| pane.view.clone()) else { return };
        match view.read(cx).chat().cloned() {
            Some(chat) => chat.update(cx, |chat, cx| chat.insert("", cx)),
            None => {
                let below = quote.contains('\n') || from != to;
                let gap = if below && self.takes_breaks(to, cx) { "\n" } else { " " };
                view.read(cx).paste_whole(gap);
            }
        }
        self.show_pane_of(&layout::leaf_id(to), window, cx);
    }
}
