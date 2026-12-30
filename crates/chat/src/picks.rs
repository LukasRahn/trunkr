//! What was picked in a chat stays with it: its model, how hard that thinks and what the agent may
//! do. Kept on this device by pane, and by conversation once that has a name, so it is there again
//! after a restart, under another account and wherever the conversation shows next. The freest mode
//! is never kept: what follows it is what counted before it.

use serde_json::{Value, json};

use crate::model::{Chat, line};
use crate::offer::Choice;

/// More than this are not kept, and no longer texts.
const MOST: usize = 400;
const LONG: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    /// Empty: no pane shows it.
    pane: String,
    agent: String,
    talk: Option<String>,
    choice: Choice,
}

/// The one that changed last stands first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picks(Vec<Kept>);

impl Picks {
    /// Reads what [`Picks::json`] wrote. What does not read is left out, and so is what neither a
    /// pane of `open` nor a conversation can ask for again: a pane's name is given anew after a
    /// restart.
    pub fn read(v: &Value, open: impl Fn(&str) -> bool) -> Picks {
        let text = |v: &Value, key: &str| {
            let text = line(v.get(key).and_then(Value::as_str)?);
            Some(text).filter(|text| !text.is_empty() && text.len() <= LONG)
        };
        let kept = |v: &Value| {
            let choice = Choice {
                model: text(v, "model"),
                effort: text(v, "effort"),
                mode: text(v, "mode"),
            };
            let pane = text(v, "pane").filter(|pane| open(pane)).unwrap_or_default();
            let kept = Kept { pane, agent: text(v, "agent")?, talk: text(v, "talk"), choice };
            let found = !kept.pane.is_empty() || kept.talk.is_some();
            (found && kept.choice != Choice::default()).then_some(kept)
        };
        let all = v.as_array().into_iter().flatten().filter_map(kept);
        Picks(all.take(MOST).collect())
    }

    pub fn json(&self) -> Value {
        let one = |kept: &Kept| {
            let Choice { model, effort, mode } = &kept.choice;
            json!({
                "pane": kept.pane, "agent": kept.agent, "talk": kept.talk,
                "model": model, "effort": effort, "mode": mode,
            })
        };
        self.0.iter().map(one).collect()
    }

    fn at(&self, pane: &str, agent: &str, talk: Option<&str>) -> Option<usize> {
        let mine = |kept: &&Kept| kept.agent == agent;
        let find = |is: &dyn Fn(&Kept) -> bool| self.0.iter().position(|k| mine(&k) && is(k));
        // Another conversation in its pane is not what was picked for.
        let other = |kept: &Kept| kept.talk.as_deref().zip(talk).is_some_and(|(a, b)| a != b);
        find(&|kept| talk.is_some() && kept.talk.as_deref() == talk)
            .or_else(|| find(&|kept| kept.pane == pane && !other(kept)))
    }

    /// What was picked in the chat of `agent` in `pane`, or in conversation `talk` wherever that was.
    pub fn of(&self, pane: &str, agent: &str, talk: Option<&str>) -> Option<&Choice> {
        self.at(pane, agent, talk).map(|at| &self.0[at].choice)
    }

    /// Keeps `choice` for the chat of `agent` in `pane` with conversation `talk`. `false`: it was
    /// known.
    pub fn keep(&mut self, pane: &str, agent: &str, talk: Option<&str>, choice: &Choice) -> bool {
        let kept = Kept {
            pane: pane.to_owned(),
            agent: agent.to_owned(),
            talk: talk.map(str::to_owned),
            choice: choice.clone(),
        };
        if self.at(pane, agent, talk).is_some_and(|at| self.0[at] == kept) {
            return false;
        }
        // One for each pane: the conversation it showed before has its own still.
        self.0.retain(|k| talk.is_none() || k.talk.as_deref() != talk);
        self.0.retain(|k| k.pane != pane || k.talk.is_some() && k.talk.as_deref() != talk);
        self.0.iter_mut().filter(|k| k.pane == pane).for_each(|k| k.pane.clear());
        if *choice != Choice::default() {
            self.0.insert(0, kept);
        }
        self.0.truncate(MOST);
        true
    }

    /// Pane `now` stands where `was` stood.
    pub fn moved(&mut self, was: &str, now: &str) {
        self.0.iter_mut().filter(|k| k.pane == was).for_each(|k| k.pane = now.to_owned());
    }
}

/// What `chat` may do now, where a later start may do it by itself: `None` for the freest mode.
pub fn lasting_mode(chat: &Chat) -> Option<&str> {
    let now = chat.mode.as_deref()?;
    let full = chat.modes.iter().any(|mode| mode.id == now && mode.full);
    (!full).then_some(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(model: &str, mode: Option<&str>) -> Choice {
        Choice { model: Some(model.into()), effort: None, mode: mode.map(str::to_owned) }
    }

    /// WHEN the app starts again THEN what was picked in a chat is there for its pane and for its
    /// conversation, and for no other.
    #[test]
    fn picks_stay_with_their_chat() {
        let mut picks = Picks::default();
        assert!(picks.keep("pane-1", "claude", None, &choice("a", Some("plan"))));
        assert!(picks.keep("pane-1", "claude", Some("t-1"), &choice("a", Some("plan"))));
        assert!(!picks.keep("pane-1", "claude", Some("t-1"), &choice("a", Some("plan"))));
        assert!(picks.keep("pane-2", "codex", None, &choice("b", None)));
        let text = picks.json().to_string();
        let read = |open: &'static [&str]| {
            Picks::read(&serde_json::from_str(&text).unwrap(), |pane| open.contains(&pane))
        };
        let again = read(&["pane-1", "pane-2"]);
        assert_eq!(again, picks);
        assert_eq!(again.of("pane-1", "claude", None), Some(&choice("a", Some("plan"))));
        assert_eq!(again.of("pane-9", "claude", Some("t-1")), Some(&choice("a", Some("plan"))));
        assert_eq!(again.of("pane-1", "claude", Some("t-2")), None, "another conversation");
        assert_eq!(again.of("pane-1", "codex", None), None);
        // The panes are gone: a new one of that name starts as any other.
        let gone = read(&[]);
        assert_eq!(gone.of("pane-2", "codex", None), None);
        assert!(gone.of("pane-1", "claude", None).is_none());
        assert!(gone.of("pane-1", "claude", Some("t-1")).is_some());
    }

    /// WHEN another conversation begins in a pane THEN each has its own, also after a way back.
    #[test]
    fn each_conversation_of_a_pane_has_its_own() {
        let mut picks = Picks::default();
        picks.keep("pane-1", "claude", Some("t-1"), &choice("a", None));
        picks.keep("pane-1", "claude", Some("t-2"), &choice("b", None));
        assert_eq!(picks.of("pane-1", "claude", None), Some(&choice("b", None)));
        assert_eq!(picks.of("pane-1", "claude", Some("t-1")), Some(&choice("a", None)));
        picks.moved("pane-1", "pane-7");
        assert_eq!(picks.of("pane-7", "claude", None), Some(&choice("b", None)));
    }

    #[test]
    fn what_does_not_read_is_left_out() {
        for no in [
            json!(null),
            json!([3, {"pane": "p", "model": "a"}, {"agent": "claude", "model": "a"}]),
            json!([{"pane": "p", "agent": "claude"}]),
            json!([{"pane": "p", "agent": "claude", "model": "m".repeat(LONG + 1)}]),
        ] {
            assert_eq!(Picks::read(&no, |_| true), Picks::default(), "{no}");
        }
    }
}
