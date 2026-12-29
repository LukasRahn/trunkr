//! What each agent had to choose from when it last ran here, kept on this device in
//! `chat-models.json`: names the agents said, nothing of a conversation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use serde_json::{Map, Value};
use trunkr_chat::offer::Offer;

#[derive(Default)]
struct Offers {
    file: Option<PathBuf>,
    all: BTreeMap<String, Offer>,
}

impl Global for Offers {}

fn read(file: &Path) -> BTreeMap<String, Offer> {
    let all = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let all = all.as_ref().and_then(Value::as_object).into_iter().flatten();
    all.filter_map(|(id, offer)| Some((id.clone(), Offer::read(offer)?))).collect()
}

/// The disk is read once, by the first who asks.
fn offers(cx: &mut App) -> &mut Offers {
    if !cx.has_global::<Offers>() {
        let file = crate::config::data_dir(cx).map(|dir| dir.join("chat-models.json"));
        let all = file.as_deref().map(read).unwrap_or_default();
        cx.set_global(Offers { file, all });
    }
    cx.global_mut::<Offers>()
}

pub(super) fn of(agent: &str, cx: &mut App) -> Option<Offer> {
    offers(cx).all.get(agent).cloned()
}

/// Keeps `offer` of `agent`, where that is new.
pub(super) fn learn(agent: &str, offer: &Offer, cx: &mut App) {
    let known = offers(cx);
    if known.all.get(agent) == Some(offer) {
        return;
    }
    known.all.insert(agent.to_owned(), offer.clone());
    let Some(file) = &known.file else { return };
    let all: Map<String, Value> = known.all.iter().map(|(id, o)| (id.clone(), o.json())).collect();
    if let Err(e) =
        trunkr_config::atomic::write_atomic(file, Value::Object(all).to_string().as_bytes())
    {
        log::warn!("chat: the models were not kept: {e}");
    }
}

#[cfg(test)]
mod tests {
    use gpui::AppContext as _;

    use super::*;

    /// WHEN the app starts again THEN what an agent offered is still there, whatever else is in the
    /// file.
    #[test]
    fn what_was_offered_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("chat-models.json");
        assert!(read(&file).is_empty());
        std::fs::write(&file, r#"{"codex": {"models": [{"id": "a", "name": "A"}]}, "x": 3}"#)
            .unwrap();
        let all = read(&file);
        assert_eq!(all.keys().collect::<Vec<_>>(), ["codex"]);
        assert_eq!(all["codex"].models[0].name, "A");
    }

    /// WHEN two chats of an agent have another model each THEN the one that changed last is kept,
    /// and no word of the other's work changes that.
    #[gpui::test]
    fn two_chats_of_an_agent_do_not_take_turns(cx: &mut gpui::TestAppContext) {
        let config =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
        });
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let def = trunkr_core::agents::find("codex").unwrap();
        let mut chat =
            || cx.new(|cx| super::super::ChatView::new(def, folder.path().into(), None, 13.0, cx));
        let chats = [chat(), chat()];
        let model = |id: &str| trunkr_chat::model::Model {
            id: id.into(),
            resolved: id.into(),
            name: id.into(),
            about: String::new(),
            efforts: Vec::new(),
        };
        cx.update(|cx| {
            for (view, id) in chats.iter().zip(["a", "b"]) {
                view.update(cx, |view, cx| {
                    let chat = view.talk.engine.chat_mut();
                    chat.models = vec![model("a"), model("b")];
                    chat.model = Some(id.to_owned());
                    view.changed(cx);
                });
            }
            chats[0].update(cx, |view, cx| view.changed(cx));
            assert_eq!(of("codex", cx).unwrap().model.as_deref(), Some("b"));
        });
    }
}
