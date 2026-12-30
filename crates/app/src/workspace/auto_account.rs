//! "Automatic" as the account of an agent's new panes: they start on the one that has the most room
//! ([`trunkr_pulse::failover::roomiest`]) as far as is known here. That is worked out anew whenever
//! something is read of the plans, so a new pane waits for nothing. Claude Code's readings are files
//! that its hook writes around each turn: they are read again a moment after one. Codex says it
//! itself with each turn, and is asked about its other accounts once.

use std::time::Duration;

use gpui::{App, Context, Task};
use trunkr_pulse::Agent;
use trunkr_pulse::accounts::{account_key, picks_itself};

use super::Workspace;
use crate::agents;
use crate::config::AppConfig;

/// The agents whose accounts' plans can be read: only there is one the roomiest.
pub(super) const READABLE: [Agent; 2] = [Agent::Claude, Agent::Codex];
/// After a turn's end the hook asks for the reading, which takes a moment.
const AFTER_TURN: Duration = Duration::from_secs(5);

/// Whether "Automatic" is the account of `agent`'s new panes.
pub(super) fn is_automatic(agent: &str, cx: &App) -> bool {
    let config = cx.try_global::<AppConfig>().map(|config| &config.0.config);
    config.is_some_and(|config| picks_itself(config, agent))
}

impl Workspace {
    /// Something new is known of the plans, or the config changed: new panes take what is the
    /// roomiest account by now. One nobody has read about yet is read.
    pub(super) fn pick_accounts(&mut self, cx: &mut Context<Self>) {
        for agent in READABLE {
            let id = agent.name();
            let pick = is_automatic(id, cx).then(|| {
                let mut all: Vec<String> = vec![account_key(id, None)];
                all.extend(self.launcher.accounts(id).into_iter().map(|(id, _)| id));
                let looked = (agent, all.clone());
                if !self.plans.looked_for.contains(&looked) {
                    self.plans.looked_for.retain(|(of, _)| *of != agent);
                    self.plans.looked_for.push(looked);
                    let all_in =
                        |account: &trunkr_pulse::failover::Candidate, _: &[_]| account.signed_in;
                    self.read_plans(agent, None, self.main_window, all_in, |_, _, _, _| (), cx);
                }
                agents::roomiest(id, cx).map(|key| Some(key).filter(|key| *key != all[0]))
            });
            self.launcher.set_pick(id, pick.flatten());
        }
    }

    /// An agent finished a turn: what that used is read once its hook has asked.
    pub(super) fn plans_after_turn(&mut self, agent: Agent, cx: &mut Context<Self>) {
        if agent != Agent::Claude || self.plans.after_turn.is_some() {
            return;
        }
        let read: Task<()> = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AFTER_TURN).await;
            let _ = this.update(cx, |ws, cx| {
                ws.plans.after_turn = None;
                ws.look_at_plans(cx);
            });
        });
        self.plans.after_turn = Some(read);
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;
    use trunkr_pulse::accounts::AUTO;

    use super::super::failover::tests::setup;
    use super::*;
    use crate::config::set_setting;

    /// WHEN new panes use "Automatic" THEN they start on the account with the most room, and on
    /// another once that one is used up; without a word of the plans on the one set before.
    #[gpui::test]
    fn a_new_pane_starts_where_the_most_room_is(cx: &mut TestAppContext) {
        let (view, cx, two) = setup(cx);
        let home = two.tmp.path().join("home");
        let folder = |id: &str, cx: &mut gpui::VisualTestContext| {
            let id = (!id.is_empty()).then_some(id);
            cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, id).unwrap().folder)
        };
        let login = |mail: &str| {
            let account = json!({"emailAddress": format!("{mail}@example.test")});
            json!({"oauthAccount": account, "claudeAiOauth": {"accessToken": "t"}}).to_string()
        };
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".claude.json"), login("own")).unwrap();
        let read = |id: &str, pct: u8, cx: &mut gpui::VisualTestContext| {
            let dir = folder(id, cx);
            std::fs::create_dir_all(dir.join(trunkr_core::names::PULSE_DIR)).unwrap();
            if !id.is_empty() {
                std::fs::write(dir.join(".claude.json"), login(id)).unwrap();
            }
            let at = trunkr_core::clock::epoch_now_ms();
            let limit = json!({"k": "five_hour", "u": pct, "r": null});
            let file = dir.join(trunkr_core::names::PULSE_DIR).join("usage-cache.json");
            std::fs::write(file, json!({"at": at, "lim": [limit]}).to_string()).unwrap();
        };
        let look = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.look_at_plans(cx)));
            cx.run_until_parked();
        };
        let starts = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).launcher.default_account("claude"))
        };
        cx.update(|_, cx| set_setting(cx, "defaultClaudeAccountId", json!("p")));
        cx.run_until_parked();
        read("", 70, cx);
        read("w", 20, cx);
        read("p", 60, cx);
        look(cx);
        assert_eq!(starts(cx).as_deref(), Some("p"), "it is not automatic");
        cx.update(|_, cx| set_setting(cx, AUTO, json!({"claude": true})));
        cx.run_until_parked();
        assert_eq!(starts(cx).as_deref(), Some("w"));
        let first = cx.update(|_, cx| {
            let claude = trunkr_core::agents::find("claude").unwrap();
            view.read(cx).accounts_to_start(claude).remove(0).1
        });
        assert_eq!(first, "Work", "the list of a new agent has it in front");
        read("w", 97, cx);
        read("p", 80, cx);
        look(cx);
        assert_eq!(starts(cx), None, "the agent's own login");
    }
}
