//! What is picked in the chats, kept on this device in `chat-picks.json`: the names of a model, of
//! how hard it thinks and of what the agent may do, by pane and conversation, nothing that was said
//! ([`trunkr_chat::picks`]). A chat begins with its own wherever it starts again, and the agent's
//! terminal starts with them when it takes the chat's place. Full access is never among them: it
//! counts until the agent ends, and only the user's click starts one with it.

use std::path::{Path, PathBuf};

use gpui::{App, Context, Entity, Window};
use serde_json::Value;
use trunkr_chat::command;
use trunkr_chat::offer::Choice;
use trunkr_chat::picks::Picks;
use trunkr_core::agents::of_line;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_core::shell::PaneLaunch;

use super::Workspace;
use crate::chat_pane::{ChatEvent, ChatView};
use crate::launch::Launch;

/// A file larger than this is none of ours.
const LARGEST: u64 = 1_000_000;

#[derive(Default)]
pub(super) struct ChatPicks {
    file: Option<PathBuf>,
    /// `None`: nobody asked yet.
    all: Option<Picks>,
    /// The pane whose agent starts with Full access, this once.
    full: Option<PaneId>,
}

impl ChatPicks {
    pub(super) fn moved(&mut self, was: PaneId, now: PaneId) {
        if let Some(all) = &mut self.all {
            all.moved(&leaf_id(was), &leaf_id(now));
        }
    }

    fn save(&self) {
        let Some((file, all)) = self.file.as_ref().zip(self.all.as_ref()) else { return };
        let text = all.json().to_string();
        if let Err(e) = trunkr_config::atomic::write_atomic(file, text.as_bytes()) {
            log::warn!("chat: what was picked was not kept: {e}");
        }
    }
}

fn read(file: &Path) -> Option<Value> {
    let small = std::fs::metadata(file).ok()?.len() <= LARGEST;
    small.then(|| std::fs::read(file).ok()).flatten().and_then(|b| serde_json::from_slice(&b).ok())
}

impl Workspace {
    /// The disk is read once, by the first who asks: before any pane is opened anew.
    fn chat_picks(&mut self, cx: &App) -> &mut Picks {
        if self.picks.all.is_none() {
            self.picks.file = crate::config::data_dir(cx).map(|dir| dir.join("chat-picks.json"));
            let left = self.picks.file.as_deref().and_then(read).unwrap_or_default();
            let open = |leaf: &str| self.panes.keys().any(|pane| leaf_id(*pane) == leaf);
            self.picks.all = Some(Picks::read(&left, open));
        }
        self.picks.all.get_or_insert_default()
    }

    /// The chat in pane `pane` begins with what was picked in it, or in conversation `talk`.
    pub(super) fn begin_as_picked(
        &mut self,
        pane: PaneId,
        chat: &Entity<ChatView>,
        talk: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let full = self.picks.full.take() == Some(pane);
        let talk = talk.map(str::to_owned).or_else(|| self.talk_of(pane, cx));
        let agent = chat.read(cx).agent().id;
        let picks = self.chat_picks(cx).of(&leaf_id(pane), agent, talk.as_deref()).cloned();
        if let Some(picks) = picks {
            chat.update(cx, |chat, _| chat.begins_with(picks, full));
        }
    }

    /// The chat in pane `pane`, whose agent ran on, knows what was picked in it.
    pub(super) fn runs_as_picked(
        &mut self,
        pane: PaneId,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        let (talk, agent) = (self.talk_of(pane, cx), chat.read(cx).agent().id);
        let picks = self.chat_picks(cx).of(&leaf_id(pane), agent, talk.as_deref()).cloned();
        if let Some(picks) = picks {
            chat.update(cx, |chat, _| chat.runs_with(picks));
        }
    }

    /// What is picked in `chat` from now on is kept.
    pub(super) fn heeds_picks(&mut self, chat: &Entity<ChatView>, cx: &mut Context<Self>) {
        cx.subscribe(chat, |ws, chat, event: &ChatEvent, cx| {
            if !matches!(event, ChatEvent::Picked) {
                return;
            }
            let Some(pane) = ws.chats.iter().find(|(_, c)| **c == chat).map(|(id, _)| *id) else {
                return;
            };
            let talk = ws.talk_of(pane, cx);
            let (agent, picks) = (chat.read(cx).agent().id, chat.read(cx).picks().clone());
            if ws.chat_picks(cx).keep(&leaf_id(pane), agent, talk.as_deref(), &picks) {
                ws.picks.save();
            }
        })
        .detach();
    }

    /// The line the agent of pane `pane` starts with now that `launch` begins: its terminal with
    /// what was picked in the chat it takes the place of, a chat with Full access if the user just
    /// turned that on.
    pub(super) fn start_as_picked(
        &mut self,
        pane: PaneId,
        launch: &PaneLaunch,
        launched: &mut Launch,
        cx: &App,
    ) {
        let full = self.picks.full == Some(pane);
        let Some(line) = launched.lines.last_mut().filter(|_| launched.held.is_none()) else {
            return;
        };
        let Some(def) = of_line(line) else { return };
        if launch.chat {
            match command::in_full(def, line).filter(|_| full) {
                Some(new) => *line = new,
                None => self.picks.full = None,
            }
        } else if let Some(chat) = self.chats.get(&pane).filter(|c| c.read(cx).agent().id == def.id)
        {
            *line = command::picked(def, line, chat.read(cx).picks());
        }
    }

    /// The user turned Full access on in the chat of pane `pane`: its agent starts again with it.
    pub(super) fn ask_full_access(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.picks.full = Some(pane);
            ws.restart_chat(pane, window, cx);
            // Nothing started: no later start is meant.
            ws.picks.full = None;
        };
        let Some(ends) = self.ends_by_restart(pane, cx).said() else {
            return start(self, window, cx);
        };
        let body = format!("The agent restarts with its conversation. {ends}");
        let asked = ("Turn on Full access?".to_owned(), body, "Restart".to_owned());
        self.ask_anew(pane, asked, window, cx, start);
    }

    /// What was picked for the chat in pane `pane` before it began.
    pub(super) fn picked_before(&mut self, pane: PaneId, choice: Choice, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat_in(pane, cx) {
            chat.update(cx, |chat, cx| {
                chat.begins_with(choice, false);
                cx.emit(ChatEvent::Picked);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use trunkr_secrets::SafeStorage;

    use super::*;
    use crate::holders::chat::Found;
    use crate::holders::chat::tests::{agent, holders_in};
    use crate::workspace::chat_unsent::tests::{chat, shop, started};
    use crate::workspace::projects::tests::change;

    fn plans() -> Choice {
        let some = |text: &str| Some(text.to_owned());
        Choice { model: some("opus"), effort: some("max"), mode: some("plan") }
    }

    /// WHEN the app starts again THEN a chat begins with what was picked in it, and one that starts
    /// with Full access keeps that until it ends.
    #[gpui::test]
    fn picks_outlast_the_app(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, shown, first) = started(data.path(), &folder, &key, cx);
        first.update(|_, cx| assert_eq!(*shown.read(cx).picks(), Choice::default()));
        change(&view, first, |ws, _, cx| ws.picked_before(1, plans(), cx));
        let on_disk = std::fs::read_to_string(data.path().join("chat-picks.json")).unwrap();
        assert!(on_disk.contains("\"plan\""), "{on_disk}");

        let (view, shown, second) = started(data.path(), &folder, &key, cx);
        second.update(|_, cx| assert_eq!(*shown.read(cx).picks(), plans()));
        change(&view, second, |ws, window, cx| {
            ws.ask_full_access(1, window, cx);
            assert_eq!(ws.picks.full, None, "for this one start alone");
            assert_eq!(*ws.chats[&1].read(cx).picks(), plans(), "it is what counts after it");
        });
    }

    /// WHEN a chat whose agent ran on comes back THEN what was picked in it is still known, so that
    /// another pick keeps the rest; its agent's process is the one its pane names.
    #[gpui::test]
    fn picks_stay_with_an_agent_that_ran_on(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, _, cx) = started(data.path(), &folder, &key, cx);
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        agent(&holders, "pane-1", 1, None).0.let_go();
        let found = holders.find(&["pane-1".into()]).remove("pane-1");
        let Some(Found::Chat(kept)) = found else { panic!("it does not run") };
        let pid = kept.program.pid();
        change(&view, cx, |ws, _, cx| ws.picked_before(1, plans(), cx));
        change(&view, cx, |ws, window, cx| ws.rejoin_chats(vec![(1, *kept)], window, cx));
        change(&view, cx, |ws, _, cx| {
            assert_eq!(*ws.chats[&1].read(cx).picks(), plans());
            assert_eq!(ws.panes[&1].view.read(cx).program_pid(cx), Some(pid));
        });
    }

    /// WHEN a chat goes on in its terminal THEN the agent starts there with what was picked, and
    /// Full access is only in the line of the chat it was turned on in.
    #[gpui::test]
    fn the_terminal_starts_as_picked(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, _, cx) = started(data.path(), &folder, &key, cx);
        change(&view, cx, |ws, _, cx| {
            ws.picked_before(1, plans(), cx);
            let line = |ws: &mut Workspace, launch: &PaneLaunch| {
                let workspace = ws.workspace_launch(1, cx);
                let mut launched = ws.launcher.launch_pane(1, launch, &workspace, &[]).unwrap();
                ws.start_as_picked(1, launch, &mut launched, cx);
                launched.lines.last().cloned().unwrap()
            };
            let (chat, terminal) = (chat(&folder), PaneLaunch { chat: false, ..chat(&folder) });
            assert_eq!(
                line(ws, &terminal),
                "claude --model opus --effort max --permission-mode plan"
            );
            assert_eq!(line(ws, &chat), "claude", "a chat is told once it is up");
            ws.picks.full = Some(1);
            assert_eq!(line(ws, &chat), "claude --permission-mode bypassPermissions");
            ws.chats.clear();
            assert_eq!(line(ws, &terminal), "claude", "it was no chat before");
        });
    }
}
