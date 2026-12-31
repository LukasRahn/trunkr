//! "Close others" and "Close finished" of a tab's menu and the search: several tabs of one checkout
//! close on one question, and one Undo brings them all back where they were.

use gpui::{Context, Window};
use trunkr_core::dialog::{Ends, first_of, names_of};
use trunkr_core::layout::{MAX_CLOSED_TABS, PaneId, TabKey};

use super::messages::Message;
use super::sidebar::{Act, item};
use super::{CloseFinished, CloseOthers, ReopenTab, Workspace};
use crate::icons;
use trunkr_ui::MenuItem;

/// Which tabs of a checkout close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Which {
    /// All but the one asked on.
    Others,
    /// Those whose agents are done, with nothing left that runs.
    Finished,
}

/// A tab that closed, as it was before any of them did.
struct Was {
    /// Its place among the tabs.
    index: usize,
    /// What Alt+T knows it by.
    key: TabKey,
    /// It was the one in front.
    front: bool,
}

impl Workspace {
    pub(super) fn close_others(
        &mut self,
        _: &CloseOthers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_many_here(Which::Others, window, cx);
    }

    pub(super) fn close_finished(
        &mut self,
        _: &CloseFinished,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_many_here(Which::Finished, window, cx);
    }

    /// Of the tab in front.
    fn close_many_here(&mut self, which: Which, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        if let Some(&pane) = self.panes_in_tab(self.tabs.active_index()).first() {
            self.close_many(which, pane, window, cx);
        }
    }

    /// The rows of the menu of the tab that holds `pane`, each with how many tabs it closes; none
    /// that would close nothing.
    pub(super) fn close_many_rows(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut rows = Vec::new();
        for (which, label) in [(Which::Others, "Close others"), (Which::Finished, "Close finished")]
        {
            let tabs = self.tabs_to_close(which, pane, cx);
            // The menu's "Close tab" closes this one alone.
            let own = tabs.len() == 1 && self.tab_index_of_pane(pane) == Some(tabs[0]);
            let count = tabs.len();
            if count > 0 && !own {
                let act: Act =
                    Box::new(move |ws, window, cx| ws.close_many(which, pane, window, cx));
                rows.push(
                    item(label, act, cx).icon(icons::CLOSE).right(count.to_string()).danger(),
                );
            }
        }
        rows
    }

    /// The tabs of the checkout of the tab that holds `pane`, by their places, that `which` closes.
    pub(super) fn tabs_to_close(
        &self,
        which: Which,
        pane: PaneId,
        cx: &Context<Self>,
    ) -> Vec<usize> {
        let Some(own) = self.tab_index_of_pane(pane) else { return Vec::new() };
        let here = self.spot_of_tab(own);
        (0..self.tabs.count())
            .filter(|&index| {
                !self.panes_in_tab(index).is_empty() && self.spot_of_tab(index) == here
            })
            .filter(|&index| match which {
                Which::Others => index != own,
                Which::Finished => self.is_finished(index, cx),
            })
            .collect()
    }

    /// Whether an agent worked in tab `index` and is done, or its terminal ended, and nothing in it
    /// is lost by closing it. Not a tab nothing happened in yet: that one waits to be used.
    fn is_finished(&self, index: usize, cx: &Context<Self>) -> bool {
        let panes = self.panes_in_tab(index);
        let over = |id: &PaneId| {
            let Some(pane) = self.panes.get(id) else { return false };
            // One that never started waits for the user's word.
            let ended = self.ssh_panes.get(id).is_some_and(|shell| shell.ended.is_some());
            pane.refusal.is_none()
                && (ended || self.agent_of(*id, cx).is_some() && pane.agent.remembered.is_some())
        };
        // One that waits at its plan's limit, or has yet to go on after a restart, is not done.
        let waits = |id: &PaneId| {
            self.rests_for_now(*id) || self.panes.get(id).is_some_and(|pane| pane.limit.is_met())
        };
        panes.iter().any(over)
            && !panes.iter().any(waits)
            && self.ends_in(&panes, cx) == Ends::default()
    }

    /// Asks once, then closes them; one alone closes as its own × would close it.
    pub(super) fn close_many(
        &mut self,
        which: Which,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs = self.tabs_to_close(which, pane, cx);
        // Each by a pane of it: the places can shift while the question is up.
        let firsts: Vec<PaneId> =
            tabs.iter().filter_map(|&tab| self.panes_in_tab(tab).first().copied()).collect();
        match *firsts.as_slice() {
            [] => {
                let why = match which {
                    Which::Others => "There is no other tab here",
                    Which::Finished => "No tab here is finished",
                };
                return trunkr_ui::flash_refused(window, cx, why);
            }
            [one] => return self.close_tab_of(one, window, cx),
            _ => {}
        }
        let names: Vec<_> = tabs.iter().map(|&tab| self.tab_label(tab, cx)).collect();
        let panes: Vec<PaneId> = tabs.iter().flat_map(|&tab| self.panes_in_tab(tab)).collect();
        let what = format!("{} tabs", tabs.len());
        let close = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.close_tabs(&firsts, window, cx);
        };
        self.ask_to_close((&what, &names_of(&names)), &panes, None, close, window, cx);
    }

    /// Closes the tabs that hold `firsts`, and offers them all back at once.
    fn close_tabs(&mut self, firsts: &[PaneId], window: &mut Window, cx: &mut Context<Self>) {
        let front = self.tabs.active_index();
        let mut tabs: Vec<usize> =
            firsts.iter().filter_map(|&pane| self.tab_index_of_pane(pane)).collect();
        tabs.sort_unstable();
        tabs.dedup();
        let names: Vec<_> = tabs.iter().map(|&tab| self.tab_label(tab, cx)).collect();
        let mut was = Vec::new();
        // The last first: those before it keep their places, and Alt+T brings the first back first.
        for &index in tabs.iter().rev() {
            self.close_tab_at(index, window, cx);
            if let Some((key, _)) = self.tabs.last_closed() {
                was.push(Was { index, key, front: index == front });
            }
        }
        // More than Alt+T remembers.
        let forgotten = was.len().saturating_sub(MAX_CLOSED_TABS);
        was.drain(..forgotten);
        was.reverse();
        // The others went while the question was up.
        let title = match tabs.len() {
            0 => return,
            1 => "Tab closed".to_owned(),
            count => format!("{count} tabs closed"),
        };
        let undo = Message::news(title, first_of(&names))
            .why(names_of(&names))
            .sign(crate::icons::TABS)
            .action("Undo", move |ws, window, cx| ws.reopen_tabs(&was, window, cx));
        self.offer_undo(undo, cx);
    }

    /// Brings the tabs `was` back into their places, the first one first, as far as Alt+T still has
    /// them. The one that was in front is again, else the one that is now stays.
    fn reopen_tabs(&mut self, was: &[Was], window: &mut Window, cx: &mut Context<Self>) {
        let mut shows = self.tabs.tab_key(self.tabs.active_index());
        for Was { index, key, front } in was {
            if self.tabs.last_closed().is_none_or(|(last, _)| last != *key) {
                break;
            }
            let before = self.tabs.count();
            self.reopen_tab(&ReopenTab, window, cx);
            // One that was open again by now only came to the front.
            if self.tabs.count() > before {
                let key = self.tabs.tab_key(before);
                if *front || shows.is_none() {
                    shows = key;
                }
                self.tabs.move_tab(before, (*index).min(before));
            }
        }
        if let Some(index) = shows.and_then(|key| self.tabs.index_of_key(key)) {
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::session::Tab;

    use super::super::projects::tests::window;
    use super::*;

    /// Five tabs of no project, the first in front, whose shells run nothing.
    fn five(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let tab = |n: u64| Tab {
            title: ["One", "Two", "Three", "Four", "Five"][n as usize - 1].into(),
            tree: json!({"type": "leaf", "id": format!("pane-{n}")}),
            workspace_id: None,
            open_root: None,
            place: None,
        };
        let (view, cx) = window(json!([]), (1..=5).map(tab).collect(), cx);
        super::super::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                for id in 1..=5 {
                    let pane = ws.panes.get_mut(&id).unwrap();
                    pane.refusal = None;
                    pane.view.update(cx, |pane, _| pane.pretend_empty());
                }
                ws.ssh_panes.values_mut().for_each(|shell| shell.ended = None);
            })
        });
        (view, cx)
    }

    fn titles(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (0..ws.tabs.count()).map(|tab| ws.tab_label(tab, cx).to_string()).collect()
        })
    }

    fn undo(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.undo_message(window, cx)));
        cx.run_until_parked();
    }

    /// WHEN "Close others" is chosen on a tab THEN one question names the others, its yes closes
    /// them, and one Undo brings them all back into their places, the one that was in front too.
    #[gpui::test]
    fn the_others_close_on_one_question_and_come_back_with_one_undo(cx: &mut TestAppContext) {
        let (view, cx) = five(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.close_many(Which::Others, 3, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(titles(&view, cx).len(), 5, "it did not ask");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(titles(&view, cx), ["Three"]);
        let said = cx.update(|_, cx| view.read(cx).messages());
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0], ("4 tabs closed".into(), "One and 3 more".into()));
        undo(&view, cx);
        assert_eq!(titles(&view, cx), ["One", "Two", "Three", "Four", "Five"]);
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.active_index(), 0));
    }

    /// WHEN "Close finished" is chosen THEN only the tabs close whose agent worked and is at rest:
    /// not one that works, nor one nothing happened in yet.
    #[gpui::test]
    fn only_what_is_finished_closes(cx: &mut TestAppContext) {
        let (view, cx) = five(cx);
        let talked = |id: PaneId, status, cx: &mut VisualTestContext| {
            super::super::pulse::tests::set_status(&view, id, status, cx);
            let session = format!("019b5a00-0002-7222-8333-44445555666{id}");
            let thread =
                trunkr_pulse::agent_session::Thread::new(trunkr_pulse::Agent::Claude, &session);
            cx.update(|_, cx| {
                view.update(cx, |ws, _| ws.panes.get_mut(&id).unwrap().agent.remembered = thread)
            });
        };
        talked(2, trunkr_pulse::Status::Done, cx);
        talked(4, trunkr_pulse::Status::Done, cx);
        talked(5, trunkr_pulse::Status::Working, cx);
        let closes = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.tabs_to_close(Which::Finished, 1, cx)))
        };
        assert_eq!(closes(cx), [1, 3]);
        // One that stands at its plan's limit is not done.
        let limit = |stands: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, _| {
                    ws.panes.get_mut(&4).unwrap().limit.wait_at(stands.then_some(None))
                })
            })
        };
        limit(true, cx);
        assert_eq!(closes(cx), [1]);
        limit(false, cx);
        cx.dispatch_action(CloseFinished);
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(titles(&view, cx), ["One", "Three", "Five"]);
        undo(&view, cx);
        assert_eq!(titles(&view, cx), ["One", "Two", "Three", "Four", "Five"]);
    }
}
