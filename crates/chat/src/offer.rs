//! What an agent had to choose from when it last ran here: its models, how hard each of them can
//! think, and which of these it took. Kept so that all of it can be chosen before the agent runs
//! again. What it may do is no part of it: a new chat starts with the agent's own setting for that.

use serde_json::{Value, json};

use crate::model::{Chat, Model, line};

/// More models than this are not kept, and no longer texts.
const MODELS: usize = 1000;
const EFFORTS: usize = 12;
const LONG: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub models: Vec<Model>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// What the user chose for an agent before it starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// What it may do. Never the freest mode.
    pub mode: Option<String>,
}

impl Offer {
    /// `None` until the agent has said what it has.
    pub fn of(chat: &Chat) -> Option<Offer> {
        let few = !chat.models.is_empty() && chat.models.len() <= MODELS;
        few.then(|| Offer {
            models: chat.models.clone(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
        })
    }

    pub fn is_of(&self, chat: &Chat) -> bool {
        self.model == chat.model && self.effort == chat.effort && self.models == chat.models
    }

    /// A chat that has not begun, to choose in.
    pub fn draft(&self) -> Chat {
        Chat {
            models: self.models.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            ..Chat::default()
        }
    }

    pub fn json(&self) -> Value {
        let model = |m: &Model| {
            json!({
                "id": m.id, "resolved": m.resolved, "name": m.name, "about": m.about,
                "efforts": m.efforts,
            })
        };
        json!({
            "model": self.model, "effort": self.effort,
            "models": self.models.iter().map(model).collect::<Vec<_>>(),
        })
    }

    /// Reads what [`Offer::json`] wrote. What does not read is left out.
    pub fn read(v: &Value) -> Option<Offer> {
        let text = |v: &Value, key: &str| {
            let text = v.get(key).and_then(Value::as_str)?;
            Some(line(text)).filter(|text| text.len() <= LONG)
        };
        let model = |v: &Value| {
            let efforts = v.get("efforts").and_then(Value::as_array).into_iter().flatten();
            let efforts = efforts.filter_map(Value::as_str).map(line);
            let efforts = efforts.filter(|effort| !effort.is_empty()).take(EFFORTS).collect();
            let id = text(v, "id").filter(|id| !id.is_empty())?;
            Some(Model {
                resolved: text(v, "resolved").unwrap_or_else(|| id.clone()),
                name: text(v, "name").filter(|name| !name.is_empty())?,
                about: text(v, "about").unwrap_or_default(),
                efforts,
                id,
            })
        };
        let models = v.get("models")?.as_array()?.iter().filter_map(model).take(MODELS);
        let models: Vec<Model> = models.collect();
        (!models.is_empty()).then(|| Offer {
            models,
            model: text(v, "model"),
            effort: text(v, "effort"),
        })
    }
}

/// Model `id` in a [`Offer::draft`]. An effort it does not have becomes the one as far along.
pub fn take_model(draft: &mut Chat, id: &str) {
    let Some(model) = draft.models.iter().find(|m| m.id == id).cloned() else { return };
    let was = draft.model_now().map(|m| m.efforts.clone()).unwrap_or_default();
    let has = |effort: &String| model.efforts.contains(effort);
    if !draft.effort.as_ref().is_some_and(has) {
        let far = was.iter().position(|effort| Some(effort) == draft.effort.as_ref());
        let last = model.efforts.len().saturating_sub(1);
        draft.effort = far.and_then(|far| model.efforts.get(far.min(last))).cloned();
    }
    draft.model = Some(model.id);
}

impl Choice {
    pub fn of(draft: &Chat) -> Choice {
        let model = draft.model_now().map(|m| m.id.clone());
        Choice { model, effort: draft.effort.clone(), mode: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> Chat {
        let model = |id: &str, efforts: &[&str]| Model {
            id: id.into(),
            resolved: format!("{id}-1"),
            name: id.to_uppercase(),
            about: "Fast".into(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        };
        Chat {
            models: vec![
                model("a", &["low", "high", "max"]),
                model("b", &["low", "medium"]),
                model("c", &[]),
            ],
            model: Some("a-1".into()),
            effort: Some("max".into()),
            ..Chat::default()
        }
    }

    /// WHEN an agent ran here THEN what it had to choose from is known again after a restart.
    #[test]
    fn what_an_agent_offers_is_kept() {
        assert_eq!(Offer::of(&Chat::default()), None);
        let chat = chat();
        let offer = Offer::of(&chat).unwrap();
        assert!(offer.is_of(&chat));
        let text = offer.json().to_string();
        assert_eq!(Offer::read(&serde_json::from_str(&text).unwrap()), Some(offer));
    }

    #[test]
    fn what_does_not_read_is_left_out() {
        for no in [json!(null), json!({"models": []}), json!({"models": [{"id": "a"}, 3]})] {
            assert_eq!(Offer::read(&no), None);
        }
        let some = json!({"models": [{"id": "a", "name": "A\nB"}, {"name": "no id"}], "model": 3});
        let some = Offer::read(&some).unwrap();
        assert_eq!((some.models.len(), some.model), (1, None));
        assert_eq!(some.models[0].name, "A");
    }

    /// WHEN a model without the level in use is chosen THEN the one as far along counts.
    #[test]
    fn an_effort_goes_along_to_another_model() {
        let mut draft = Offer::of(&chat()).unwrap().draft();
        take_model(&mut draft, "b");
        assert_eq!(draft.effort.as_deref(), Some("medium"));
        take_model(&mut draft, "nowhere");
        let of = |id: &str, effort: Option<&str>| Choice {
            model: Some(id.into()),
            effort: effort.map(str::to_owned),
            mode: None,
        };
        let chosen = of("b", Some("medium"));
        assert_eq!(Choice::of(&draft), chosen);
        take_model(&mut draft, "c");
        assert_eq!(Choice::of(&draft), of("c", None));
    }
}
