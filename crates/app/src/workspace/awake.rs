//! The computer stays awake while agents work ([`trunkr_core::awake`], `settings.keepAwake`), one
//! that goes on by itself after a limit before long too. Looked at with the sweep of the waits,
//! every half a minute. If it slept all the same, by its lid or its battery, a message says so once
//! it is awake again: what they do may have stopped.

use gpui::Context;
use serde_json::json;
use trunkr_core::awake::{self, Awake, Clocks};
use trunkr_core::layout::PaneId;
use trunkr_pulse::usage::days::agent_time;

use super::pulse::SWEEP;
use super::{Message, Workspace};
use crate::awake::{Hold, battery, clocks};
use crate::config::{set_setting, setting};

/// So many looks without a word of an agent's, and it no longer counts.
const SILENT: u32 = (awake::SILENT / SWEEP.as_millis() as u64) as u32;

/// What the workspace knows of it.
#[derive(Default)]
pub(super) struct KeepAwake {
    rule: Awake,
    hold: Option<Hold>,
    last: Option<Look>,
}

/// One look: when, who worked, and whether the computer ran on its battery.
struct Look {
    at: Clocks,
    working: Vec<PaneId>,
    battery: bool,
}

impl Workspace {
    /// Looks who works, and holds the computer awake or lets it go.
    pub(super) fn watch_awake(&mut self, cx: &mut Context<Self>) {
        self.look_awake(clocks(), battery(), cx);
    }

    fn look_awake(&mut self, at: Clocks, battery: bool, cx: &mut Context<Self>) {
        for pane in self.panes.values_mut() {
            pane.pulse.silent = pane.pulse.silent.saturating_add(1);
        }
        let on = setting(cx, awake::KEY, true);
        let counts = |id: &PaneId| self.panes.get(id).is_some_and(|p| p.pulse.silent <= SILENT);
        let mut working: Vec<PaneId> = self.panes.keys().copied().filter(counts).collect();
        working.retain(|&id| self.agent_works(id, cx));
        let works = !working.is_empty() || self.goes_on_within(awake::AHEAD, cx);
        let keeps = self.awake.rule.keeps(works, on && !battery, at.all);
        match keeps {
            true if self.awake.hold.is_none() => self.awake.hold = Hold::take(),
            true => {}
            false => self.awake.hold = None,
        }
        let Some(last) = self.awake.last.replace(Look { at, working, battery }) else { return };
        let slept = awake::slept(last.at, at, SWEEP.as_millis() as u64);
        if let Some(slept) = slept.filter(|_| !last.working.is_empty()) {
            self.say_slept(slept, last, on, cx);
        }
    }

    /// The computer slept while the agents of `last` worked.
    fn say_slept(&mut self, slept: u64, last: Look, on: bool, cx: &mut Context<Self>) {
        let line = awake::line(&agent_time(slept as f64), last.working.len());
        let said = Message::news("This computer", line);
        let said = match last.working[..] {
            [pane] => said.pane(pane),
            _ => said,
        };
        self.say(
            match (on, last.battery) {
                (false, _) => said.action("Keep it awake", |_, _, cx| {
                    set_setting(cx, awake::KEY, json!(true));
                }),
                (true, true) => said.why("On battery it may sleep while agents work"),
                (true, false) => said.why("Its lid or its own menu still sends it to sleep"),
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_pulse::Status;

    use super::super::pulse::tests::{set_status, setup};
    use super::*;

    const MINUTE: u64 = 60_000;

    /// Awake at `minute` of a computer that has slept `slept` minutes so far.
    fn look(
        ws: &Entity<Workspace>,
        minute: u64,
        slept: u64,
        on_battery: bool,
        cx: &mut VisualTestContext,
    ) {
        let at = Clocks { all: minute * MINUTE, awake: (minute - slept) * MINUTE };
        ws.update(cx, |ws, cx| ws.look_awake(at, on_battery, cx));
    }

    fn held(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        ws.read_with(cx, |ws, _| ws.awake.hold.is_some())
    }

    #[gpui::test]
    fn a_working_agent_holds_it_awake(cx: &mut TestAppContext) {
        let (ws, cx) = setup(cx, 1);
        look(&ws, 1, 0, false, cx);
        assert!(!held(&ws, cx), "nobody works");
        set_status(&ws, 1, Status::Working, cx);
        look(&ws, 2, 0, false, cx);
        assert!(held(&ws, cx));
        look(&ws, 3, 0, true, cx);
        assert!(!held(&ws, cx), "on battery");
        look(&ws, 4, 0, false, cx);
        assert!(held(&ws, cx));
        set_status(&ws, 1, Status::Done, cx);
        look(&ws, 5, 0, false, cx);
        assert!(held(&ws, cx), "a moment longer");
        look(&ws, 9, 0, false, cx);
        assert!(!held(&ws, cx));
    }

    #[gpui::test]
    fn the_switch_lets_it_sleep(cx: &mut TestAppContext) {
        let (ws, cx) = setup(cx, 1);
        set_status(&ws, 1, Status::Working, cx);
        cx.update(|_, cx| set_setting(cx, awake::KEY, json!(false)));
        look(&ws, 1, 0, false, cx);
        assert!(!held(&ws, cx));
        // It slept: the message has the switch.
        look(&ws, 61, 60, false, cx);
        let said = ws.read_with(cx, |ws, _| ws.messages());
        assert_eq!(said.last().unwrap().1, "Slept 1 h while an agent worked");
    }

    #[gpui::test]
    fn an_agent_that_says_nothing_counts_no_longer(cx: &mut TestAppContext) {
        let (ws, cx) = setup(cx, 1);
        set_status(&ws, 1, Status::Working, cx);
        look(&ws, 1, 0, false, cx);
        assert!(held(&ws, cx));
        ws.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().pulse.silent = SILENT);
        look(&ws, 200, 0, false, cx);
        assert!(!held(&ws, cx));
        set_status(&ws, 1, Status::Working, cx);
        look(&ws, 201, 0, false, cx);
        assert!(held(&ws, cx), "it spoke again");
    }

    #[gpui::test]
    fn nobody_hears_of_a_sleep_while_nobody_worked(cx: &mut TestAppContext) {
        let (ws, cx) = setup(cx, 1);
        look(&ws, 1, 0, false, cx);
        look(&ws, 600, 590, false, cx);
        assert!(ws.read_with(cx, |ws, _| ws.messages()).is_empty());
    }
}
