//! "Later" and "Mark as unread" on a pane's agent (`trunkr_pulse::later`): in the menu of its row and
//! of its header, and behind "Later" on its row in the bell's list. One that is put off neither marks
//! its pane nor counts in the bell, a faint clock stands where its mark was. Once its time has come
//! the user hears of it again, as of one that comes to need them.

use gpui::{AnyElement, App, Context, Window, div, prelude::*, px};
use trunkr_chat::when::ahead;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_pulse::bell::Kind;
use trunkr_pulse::display::{self, Notice};
use trunkr_pulse::later::{Later, Put};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::{Key, PulseInfo, Status};
use trunkr_ui::{MenuFamily, MenuItem, hsla, mono_ms};

use super::Workspace;
use super::pulse::state_mark;
use crate::icons;

/// The clock is a line drawing: at a mark's size its hands would run into each other.
const CLOCK: f32 = 1.3;

impl Workspace {
    fn put_on(&self, id: PaneId) -> Option<Put> {
        self.panes.get(&id)?.pulse.put
    }

    /// Whether the user put the state of pane `id` off, and until when (Unix ms; `None`: until it
    /// changes). A question on a card is there to see all the same.
    pub(super) fn put_off(&self, id: PaneId) -> Option<Option<u64>> {
        match self.put_on(id)? {
            Put::Later(until) if self.question_of(id).is_none() => Some(until),
            _ => None,
        }
    }

    /// [`Self::pane_state`] as the marks, lists and counts have it: nothing of one that was put off,
    /// and Done for one marked as unread.
    pub(super) fn state_shown(&self, id: PaneId, cx: &App) -> Option<AgentState> {
        if self.put_off(id).is_some() {
            return None;
        }
        let unread = || self.put_on(id) == Some(Put::Unread);
        self.pane_state(id, cx).or_else(|| unread().then_some(AgentState::Done))
    }

    /// What marks pane `id` in its row and its header, `size` px square on the ground `on`.
    pub(super) fn mark_shown(
        &self,
        id: PaneId,
        on: Rgba,
        size: f32,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        if self.put_off(id).is_some() {
            let clock =
                icons::icon(icons::GIT_HISTORY, size * CLOCK).text_color(hsla(t.text_faint));
            // It takes the mark's room, so nothing beside it moves.
            let clock = div().flex_none().m(px(size * (1.0 - CLOCK) / 2.0)).child(clock);
            return Some(clock.into_any_element());
        }
        self.state_shown(id, cx).map(|state| state_mark(state, on, size, t))
    }

    /// What pane `id`'s mark says on hover.
    pub(super) fn mark_tip(&self, id: PaneId, cx: &App) -> String {
        if let Some(until) = self.put_off(id) {
            return format!("Later: {}", back(until));
        }
        match self.pane_state(id, cx) {
            Some(state) => self.state_tip(id, state, cx),
            None => "Marked as unread".to_owned(),
        }
    }

    /// Whether pane `id`'s agent can be put off: it needs the user or is at rest. One at work has
    /// nothing to come back with, and a question on a card stands there until it is answered.
    pub(super) fn can_wait(&self, id: PaneId, cx: &App) -> bool {
        self.agent_of(id, cx).is_some()
            && self.question_of(id).is_none()
            && self.pane_state(id, cx) != Some(AgentState::Working)
            && self.pulse_of(id, cx).is_none_or(|info| info.status != Status::Exited)
            && crate::pulse::enabled(cx)
    }

    /// "Later" and "Mark as unread" for the menu of pane `id`; none where they say nothing.
    pub(super) fn later_items(&self, id: PaneId, cx: &Context<Self>) -> Vec<MenuItem> {
        if !self.can_wait(id, cx) {
            return Vec::new();
        }
        let later = MenuItem::submenu("Later", self.later_rows(id, cx)).icon(icons::GIT_HISTORY);
        let later = match self.put_off(id) {
            Some(until) => later.right(back(until)),
            None => later,
        };
        [Some(later), self.unread_item(id, cx)].into_iter().flatten().collect()
    }

    /// Only for one that shows nothing now.
    fn unread_item(&self, id: PaneId, cx: &Context<Self>) -> Option<MenuItem> {
        (self.state_shown(id, cx).is_none() && self.put_off(id).is_none()).then(|| {
            let item = self.put_item("Mark as unread", id, Some(Put::Unread), cx);
            item.icon(icons::UNREAD).tip("It shows Done until you come back to it")
        })
    }

    fn put_item(
        &self,
        label: &'static str,
        id: PaneId,
        put: Option<Put>,
        cx: &Context<Self>,
    ) -> MenuItem {
        let this = cx.weak_entity();
        MenuItem::item(label, move |_, cx| {
            let _ = this.update(cx, |ws, cx| ws.set_put(id, put, cx));
        })
    }

    fn later_rows(&self, id: PaneId, cx: &Context<Self>) -> Vec<MenuItem> {
        let now = epoch_now_ms();
        let this = cx.weak_entity();
        let row = |later: Later| {
            let this = this.clone();
            let item = MenuItem::item(later.name(), move |_, cx| {
                // From the click on, not from when the menu opened.
                let put = Put::Later(later.ends(epoch_now_ms()));
                let _ = this.update(cx, |ws, cx| ws.set_put(id, Some(put), cx));
            });
            match later.ends(now).and_then(|at| ahead(at, now)) {
                Some(at) => item.right(at),
                None => item,
            }
        };
        let mut rows: Vec<MenuItem> = Later::ALL.into_iter().map(row).collect();
        if self.put_off(id).is_some() {
            rows.push(MenuItem::Separator);
            rows.push(self.put_item("Show it now", id, None, cx));
        }
        rows
    }

    /// The user puts `put` on pane `id`, or takes it off again.
    pub(super) fn set_put(&mut self, id: PaneId, put: Option<Put>, cx: &mut Context<Self>) {
        let later = matches!(put, Some(Put::Later(_)));
        if later {
            // What was said of it is read, and no message stands about it.
            self.messages_seen(id, true, cx);
        }
        let Some(pane) = self.panes.get_mut(&id) else { return };
        pane.pulse.put = put;
        cx.notify();
    }

    /// The rows of the bell's list for what pane `id` can be put off by, in place of that list.
    pub(super) fn open_later(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_wait(id, cx) {
            return;
        }
        let mut rows = vec![MenuItem::Head(self.pane_label(id, cx))];
        rows.extend(self.later_rows(id, cx));
        rows.extend(self.unread_item(id, cx));
        let bell = (self.bell_place(), trunkr_ui::Align::Right);
        trunkr_ui::open_dropdown_off(window, cx, MenuFamily::Floating, bell, rows);
    }

    /// Pane `id`'s row among those in the bell's list: a click goes there, and shows it at once.
    pub(super) fn later_row(&self, id: PaneId, back: String, cx: &Context<Self>) -> MenuItem {
        let (mark, this) = (self.pane_mark(id, cx), cx.weak_entity());
        let place = self.place_label(id, cx);
        let item = MenuItem::item(self.pane_label(id, cx), move |window, cx| {
            let _ = this.update(cx, |ws, cx| ws.show_pane_of(&leaf_id(id), window, cx));
        });
        let item = item.lead(move |t| mark.draw_own(tokens::ICON, t.text_faint, t));
        let this = cx.weak_entity();
        item.under(format!("{back} \u{b7} {place}")).or("Show", move |_, cx| {
            let _ = this.update(cx, |ws, cx| ws.set_put(id, None, cx));
        })
    }

    /// What was put off, the one that comes back first on top, and when each does.
    pub(super) fn waiting_for_later(&self) -> Vec<(PaneId, String)> {
        let of = |&id: &PaneId| Some((self.put_off(id)?.unwrap_or(u64::MAX), id));
        let mut panes: Vec<(u64, PaneId)> = self.panes.keys().filter_map(of).collect();
        panes.sort_unstable();
        panes.into_iter().map(|(at, id)| (id, back((at != u64::MAX).then_some(at)))).collect()
    }

    /// Whether `info`, the last word in pane `id`, leaves nobody there to come back to: the shell
    /// ended, or a session did and no agent is left ([`Self::agent_over`] does the rest).
    pub(super) fn says_it_left(&self, id: PaneId, info: Option<&PulseInfo>, cx: &App) -> bool {
        info.is_some_and(|info| {
            let over = info.key == Some(Key::Idle) && self.agent_of(id, cx).is_none();
            info.status == Status::Exited || over
        })
    }

    /// Whose time has come is back as it was, and the user hears of it.
    pub(super) fn sweep_later(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = epoch_now_ms();
        let due = |id: &PaneId| self.put_on(*id).is_some_and(|put| put.is_due(now));
        let due: Vec<PaneId> = self.panes.keys().copied().filter(due).collect();
        for id in due {
            let needs = self.pane_state(id, cx) == Some(AgentState::NeedsYou);
            // One at rest shows Done again, wherever the user was meanwhile.
            self.set_put(id, (!needs).then_some(Put::Unread), cx);
            let notice = match needs {
                true => {
                    let held = self.held_ms(id, mono_ms()).unwrap_or(0);
                    display::escalation_notice(held as i64)
                }
                false => Notice { kind: Kind::Done, line: "You put it off until now".into() },
            };
            // The reminder of a long wait says no more than this.
            if let Some(pane) = self.panes.get_mut(&id) {
                pane.pulse.wait = pane.pulse.wait.map(trunkr_pulse::wait::mark_escalated);
            }
            self.tell_notice(id, notice, window, cx);
            cx.notify();
        }
    }
}

/// When it is back, as a menu's row and a tooltip have it.
fn back(until: Option<u64>) -> String {
    match until.and_then(|at| ahead(at, epoch_now_ms())) {
        Some(at) => format!("until {at}"),
        None => "until it changes".to_owned(),
    }
}

#[cfg(test)]
mod tests;
