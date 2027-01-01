//! What is picked in a chat stays with it: each change is told to the workspace, which keeps it on
//! this device, and the next start of the agent begins with it.

use gpui::Context;
use trunkr_chat::offer::Choice;
use trunkr_chat::picks::lasting_mode;

use super::{ChatEvent, ChatView};

#[derive(Default)]
pub(super) struct Picks {
    /// What was picked. Never the freest mode.
    all: Choice,
    /// What the agent could do when that was looked at last, and its conversation then.
    mode: Option<String>,
    talk: Option<String>,
}

impl Picks {
    /// Another program of the agent is up.
    pub(super) fn anew(&mut self) {
        self.mode = None;
    }
}

impl ChatView {
    /// What was picked here.
    pub(crate) fn picks(&self) -> &Choice {
        &self.picks.all
    }

    /// The agent takes `picks` before it hears anything; `full`: but for the mode, as it starts with
    /// Full access.
    pub(crate) fn begins_with(&mut self, picks: Choice, full: bool) {
        self.picks.all = picks.clone();
        self.choice = Some(Choice { mode: picks.mode.filter(|_| !full), ..picks });
    }

    /// The agent ran on without the app, with `picks`.
    pub(crate) fn runs_with(&mut self, picks: Choice) {
        self.picks.all = picks;
    }

    /// The user picked something.
    pub(super) fn keep_pick(&mut self, pick: impl Fn(&mut Choice), cx: &mut Context<Self>) {
        let was = self.picks.all.clone();
        pick(&mut self.picks.all);
        if self.running.is_none() {
            // Its agent is still on its way.
            pick(self.choice.get_or_insert_default());
        }
        if self.picks.all != was {
            cx.emit(ChatEvent::Picked);
        }
    }

    /// The mode counts as picked however it changed: a plan the user said yes to ends its own. The
    /// first one an agent names is only its start.
    pub(super) fn note_picks(&mut self, cx: &mut Context<Self>) {
        if self.talk.begins() {
            return;
        }
        let chat = self.talk.chat();
        let (now, talk, lasts) = (chat.mode.clone(), chat.session.clone(), lasting_mode(chat));
        let lasts = lasts.map(str::to_owned);
        let was = std::mem::replace(&mut self.picks.mode, now.clone());
        if was.is_some() && was != now && (lasts.is_some() || now.is_none()) {
            self.keep_pick(|picks| picks.mode = lasts.clone(), cx);
        }
        // Its conversation has a name now, or another one: they are kept for that.
        if talk.is_some() && self.picks.talk != talk {
            self.picks.talk = talk;
            if self.picks.all != Choice::default() {
                cx.emit(ChatEvent::Picked);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{AppContext as _, TestAppContext};
    use serde_json::json;
    use trunkr_chat::claude::Claude;

    use super::*;

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// WHEN a chat starts again THEN the agent is told what was picked before it hears a word, and
    /// what is picked from then on is told on, but for the freest mode.
    #[gpui::test]
    fn picks_go_to_the_next_start(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let config =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
        });
        let folder = tempfile::tempdir().unwrap();
        let def = trunkr_core::agents::find("claude").unwrap();
        let view = cx.new(|cx| ChatView::new(def, folder.path().into(), None, 13.0, cx));
        let told = Rc::new(RefCell::new(Vec::new()));
        let kept = told.clone();
        let _heard = cx.update(|cx| {
            cx.subscribe(&view, move |view, event: &ChatEvent, cx| {
                if matches!(event, ChatEvent::Picked) {
                    kept.borrow_mut().push(view.read(cx).picks().clone());
                }
            })
        });
        let picks = Choice { model: some("opus"), effort: some("max"), mode: some("plan") };
        view.update(cx, |view, cx| {
            view.begins_with(picks.clone(), false);
            // Started with Full access on its line.
            view.meets(Box::new(Claude::new(Some("bypassPermissions"), false)));
            let models = json!([{"value": "opus", "resolvedModel": "opus", "displayName": "Opus",
                "supportedEffortLevels": ["low", "max"], "supportsEffort": true}]);
            let up = json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "t1", "response": {"models": models}}});
            view.talk.receive(&up.to_string(), 1);
            view.changed(cx);
            let chat = view.chat();
            assert_eq!(chat.effort.as_deref(), Some("max"));
            assert_eq!(chat.mode.as_deref(), Some("plan"));
        });
        assert!(told.borrow().is_empty(), "nothing was picked");
        view.update(cx, |view, cx| {
            view.talk.engine.set_mode("auto");
            view.changed(cx);
            view.talk.engine.set_mode("bypassPermissions");
            view.changed(cx);
            assert_eq!(view.chat().mode.as_deref(), Some("bypassPermissions"));
        });
        assert_eq!(*told.borrow(), [Choice { mode: some("auto"), ..picks }]);
    }
}
