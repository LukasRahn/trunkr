//! What a pane itself has to say, as one short line in its header after its name: a copy, an image
//! on its way to its host, a refusal, the close that wants a second press. It never covers the
//! terminal, and it is where the pane is, in the main window or in one of its own.

use std::time::Duration;

use gpui::{Context, SharedString, Task};
use trunkr_core::layout::PaneId;
use trunkr_core::pane_drop::DropZone;
use trunkr_core::timers::HoldClock;

use super::Workspace;
use super::parts::Part;

/// What a pane has to say of its own accord.
#[derive(Default)]
pub(super) struct Hints {
    /// What goes on, until [`Workspace::drop_hint`].
    doing: Vec<SharedString>,
    /// The answer to what the user did in the pane, and whether it is a refusal.
    said: Option<(SharedString, bool)>,
    /// Takes that back once it was read.
    over: Option<Task<()>>,
}

/// How a hint reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HintKind {
    Plain,
    Refused,
    /// The next press closes the pane.
    Closes,
}

impl Workspace {
    /// Says `text` in pane `id`'s header for its reading time: the answer to what the user just did
    /// there. `refused`: it did not work.
    pub(super) fn hint(
        &mut self,
        id: PaneId,
        text: impl Into<SharedString>,
        refused: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let text = text.into();
        let read = Duration::from_millis(HoldClock::reading_ms(&text));
        pane.hints.said = Some((text, refused));
        pane.hints.over = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(read).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(pane) = ws.panes.get_mut(&id) {
                    pane.hints.said = None;
                }
                ws.redraw_header(id, cx);
            });
        }));
        self.redraw_header(id, cx);
    }

    /// Says `text` in pane `id`'s header while it goes on, until [`Self::drop_hint`].
    pub(super) fn hint_while(
        &mut self,
        id: PaneId,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        pane.hints.doing.push(text.into());
        self.redraw_header(id, cx);
    }

    /// The last thing that went on in pane `id` ([`Self::hint_while`]) is over.
    pub(super) fn drop_hint(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        pane.hints.doing.pop();
        self.redraw_header(id, cx);
    }

    /// The hint in pane `id`'s header now: the close that waits for its second press, before all;
    /// then what a header dragged over it would do; then the answer to the user's last deed, which
    /// is gone in a moment; then what goes on.
    pub(super) fn hint_of(&self, id: PaneId) -> Option<(SharedString, HintKind)> {
        if self.close_arm.pane == Some(id) {
            return Some(("Press again to close".into(), HintKind::Closes));
        }
        // Its name is being typed: nothing beside the field.
        if self.renames(id) {
            return None;
        }
        if self.drags.drop_hint == Some((id, DropZone::Swap)) {
            return Some(("Swap".into(), HintKind::Plain));
        }
        let hints = self.panes.get(&id).map(|pane| &pane.hints);
        if let Some((text, refused)) = hints.and_then(|h| h.said.clone()) {
            let kind = if refused { HintKind::Refused } else { HintKind::Plain };
            return Some((text, kind));
        }
        if self.handoffs.contains(&id) {
            return Some(("Writing brief\u{2026}".into(), HintKind::Plain));
        }
        hints.and_then(|h| h.doing.last().cloned()).map(|text| (text, HintKind::Plain))
    }

    /// Draws pane `id`'s header again: its card alone, or the workspace for one in its own window.
    pub(super) fn redraw_header(&self, id: PaneId, cx: &mut Context<Self>) {
        if self.detached.panes.contains_key(&id) {
            cx.notify();
        } else {
            self.notify_part(Part::Card(id), cx);
        }
    }
}
