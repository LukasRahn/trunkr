//! What the user wrote in the chats and no agent has read outlasts the app: a moment after it
//! changed, and as the app ends, it goes into one file of the data folder, its pictures
//! beside it, all sealed with the keystore's key as unsaved text is (`super::unsaved`); without a
//! keystore nothing is written. At the start it is back in its pane, where what waited to be sent
//! waits for the user. What was written in a pane that closed stays with its conversation: it is
//! back where that shows again as a chat ([`trunkr_chat::unsent`]).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Task};
use trunkr_chat::unsent::{Kept, name, read, tidy, to_json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_secrets::SafeStorage;

use super::Workspace;
use crate::chat_pane::{ChatEvent, ChatView};

/// How long after a change it is written: typing on writes once in this time.
const SOON: Duration = Duration::from_secs(1);
const FILE: &str = "chat-unsent.sealed";
/// The folder of the pictures, each in a file of its own by what is in it.
const PICTURES: &str = "chat-pictures";
const SEALED: &str = "sealed";
/// A file larger than this is none of ours.
const LARGEST: u64 = 100_000_000;

#[derive(Default)]
enum Way {
    /// There is no data folder, or what is there cannot be looked into: nothing is written over it.
    #[default]
    Off,
    /// What the last run left is on its way here. Nothing is written before.
    Reads(PathBuf),
    Open(PathBuf),
}

/// What was not sent, but for what stands in the chats themselves.
#[derive(Default)]
pub(super) struct Unsents {
    way: Way,
    keystore: Option<Arc<SafeStorage>>,
    /// Of chats that no pane shows.
    loose: Vec<Kept>,
    /// What went to the disk last, as [`Unsents::unwritten`] compares it.
    given: Vec<Kept>,
    number: u64,
    disk: Arc<Disk>,
    /// Something changed, and is written soon.
    soon: Option<Task<()>>,
}

#[derive(Default)]
struct Disk {
    /// The number of the one it has.
    has: AtomicU64,
    /// One write at a time.
    turn: Mutex<()>,
}

/// What the disk does not have yet.
pub(super) struct Unwritten {
    dir: PathBuf,
    keystore: Arc<SafeStorage>,
    all: Vec<Kept>,
    number: u64,
    disk: Arc<Disk>,
}

impl Unsents {
    /// What the last run left is still on its way.
    pub(super) fn reads(&self) -> bool {
        matches!(self.way, Way::Reads(_))
    }

    /// Takes out what belongs to the chat of `agent` in `pane`, or to conversation `talk`.
    fn take(&mut self, pane: &str, agent: &str, talk: Option<&str>) -> Option<Kept> {
        let at = self.loose.iter().position(|kept| kept.is_of(pane, agent, talk))?;
        Some(self.loose.remove(at))
    }

    /// Pane `now` stands where `was` stood: what was written there is its.
    pub(super) fn moved(&mut self, was: PaneId, now: PaneId) {
        let (was, now) = (leaf_id(was), leaf_id(now));
        let mut theirs = self.loose.iter_mut().filter(|kept| kept.pane == was);
        if let Some(kept) = theirs.next() {
            kept.pane = now;
        }
    }

    /// `all` to be written, unless the disk has it. The panes `open` shows may write on.
    fn unwritten(
        &mut self,
        mut all: Vec<Kept>,
        open: &HashSet<String>,
        cx: &App,
    ) -> Option<Unwritten> {
        let Way::Open(dir) = &self.way else { return None };
        let dir = dir.clone();
        let now = epoch_now_ms();
        tidy(&mut all, |pane| open.contains(pane), now);
        let new = plain(&all);
        // A write that failed, or still runs, is tried again.
        if self.disk.has.load(Ordering::SeqCst) == self.number && self.given == new {
            return None;
        }
        if self.keystore.is_none() {
            self.keystore = crate::config::keystore(true, cx);
        }
        let keystore = self.keystore.clone()?;
        self.given = new;
        self.number += 1;
        Some(Unwritten { dir, keystore, all, number: self.number, disk: self.disk.clone() })
    }
}

/// When a chat was seen last is no news of it.
fn plain(all: &[Kept]) -> Vec<Kept> {
    all.iter().map(|kept| Kept { at: 0, ..kept.clone() }).collect()
}

fn picture_file(dir: &Path, name: &str) -> PathBuf {
    dir.join(PICTURES).join(name).with_extension(SEALED)
}

impl Unwritten {
    pub(super) fn save(self) {
        let _turn = self.disk.turn.lock().unwrap_or_else(|e| e.into_inner());
        if self.disk.has.load(Ordering::SeqCst) >= self.number {
            return;
        }
        match self.write() {
            Ok(()) => self.disk.has.store(self.number, Ordering::SeqCst),
            Err(e) => log::error!("what waits in the chats was not kept: {e}"),
        }
    }

    fn write(&self) -> io::Result<()> {
        let (file, folder) = (self.dir.join(FILE), self.dir.join(PICTURES));
        let seal = |text: &str| self.keystore.encrypt_string(text).map_err(io::Error::other);
        let mut names = HashSet::new();
        for image in self.all.iter().flat_map(|kept| kept.what.images()) {
            let name = name(image);
            let at = picture_file(&self.dir, &name);
            if names.insert(name) && !at.is_file() {
                std::fs::create_dir_all(&folder)?;
                write_atomic(&at, seal(&image.base64)?.as_bytes())?;
            }
        }
        if self.all.is_empty() {
            gone(std::fs::remove_file(&file))?;
        } else {
            write_atomic(&file, seal(&to_json(&self.all))?.as_bytes())?;
        }
        // Those nothing names any more go last: a file that stands must find its own.
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let ours = path.extension().is_some_and(|end| end == SEALED);
            let named = path.file_stem().and_then(|name| name.to_str());
            if ours && named.is_some_and(|name| !names.contains(name)) {
                gone(std::fs::remove_file(&path))?;
            }
        }
        Ok(())
    }
}

/// A file that is not there needs no removing.
fn gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// What the last run left in `dir`. `None`: it cannot be read now, and is not to be written over.
fn left(dir: &Path, keystore: &SafeStorage) -> Option<Vec<Kept>> {
    let file = dir.join(FILE);
    let sealed = |file: &Path| -> io::Result<String> {
        if std::fs::metadata(file)?.len() > LARGEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        std::fs::read_to_string(file)
    };
    let text = match sealed(&file) {
        Ok(text) => keystore.decrypt_string(&text).ok(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => None,
        Err(e) => {
            log::warn!("what waited in the chats stays unread: {e}");
            return None;
        }
    };
    let picture = |name: &str| -> Option<Arc<str>> {
        let text = sealed(&picture_file(dir, name)).ok()?;
        Some(keystore.decrypt_string(&text).ok()?.as_str().into())
    };
    if let Some(all) = text.and_then(|text| read(&text, picture)) {
        return Some(all);
    }
    log::warn!("what waited in the chats does not read and is moved aside");
    std::fs::rename(&file, file.with_extension("bad")).ok().map(|()| Vec::new())
}

impl Workspace {
    /// At the start: what the last run left goes back into the chats, once it is read.
    pub(super) fn begin_unsent(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = crate::config::data_dir(cx) else { return };
        // The keystore only for a file: off Windows, opening it asks the system.
        if !dir.join(FILE).exists() {
            self.unsent.way = Way::Open(dir);
            return;
        }
        let Some(keystore) = crate::config::keystore(false, cx) else {
            return log::warn!("no keystore: what waited in the chats stays unread");
        };
        self.unsent.keystore = Some(keystore.clone());
        self.unsent.way = Way::Reads(dir.clone());
        let open = self.shown_panes();
        let read = cx.background_spawn(async move { left(&dir, &keystore) });
        cx.spawn(async move |this, cx| {
            let left = read.await;
            let _ = this.update(cx, |ws, cx| ws.unsent_read(left, &open, cx));
        })
        .detach();
    }

    fn shown_panes(&self) -> HashSet<String> {
        self.panes.keys().map(|&pane| leaf_id(pane)).collect()
    }

    /// `open`: the panes the last run left open.
    fn unsent_read(
        &mut self,
        left: Option<Vec<Kept>>,
        open: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let way = std::mem::take(&mut self.unsent.way);
        let (Some(left), Way::Reads(dir)) = (left, way) else { return };
        self.unsent.way = Way::Open(dir);
        self.unsent.given = plain(&left);
        // The name of a pane that closed may be a new one's by now: that is another chat.
        self.unsent.loose.extend(left.into_iter().map(|mut kept| {
            if !open.contains(&kept.pane) {
                kept.pane.clear();
            }
            kept
        }));
        let panes: Vec<PaneId> = self.chats.keys().copied().collect();
        for pane in panes {
            self.give_back(pane, None, cx);
        }
        self.may_go_on(cx);
    }

    /// The chat of pane `pane` has again what was not sent in it, or in conversation `talk`.
    pub(super) fn give_back(&mut self, pane: PaneId, talk: Option<&str>, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.get(&pane).cloned() else { return };
        let talk = talk.map(str::to_owned).or_else(|| self.talk_of(pane, cx));
        let agent = chat.read(cx).agent().id;
        let Some(kept) = self.unsent.take(&leaf_id(pane), agent, talk.as_deref()) else { return };
        chat.update(cx, |chat, cx| chat.takes_back(kept.what, kept.at, cx));
    }

    /// What changes in `chat` from now on is written soon after.
    pub(super) fn heeds_unsent(&mut self, chat: &Entity<ChatView>, cx: &mut Context<Self>) {
        let heeds = |ws: &mut Self, chat, event: &ChatEvent, cx: &mut Context<Self>| {
            if !matches!(event, ChatEvent::Unsent) {
                return;
            }
            if let Some(pane) = ws.pane_of_chat(&chat) {
                ws.promise_queue(pane, cx);
            }
            if ws.unsent.soon.is_some() {
                return;
            }
            ws.unsent.soon = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SOON).await;
                let _ = this.update(cx, |ws, cx| {
                    // This ends the task, so the write is one of its own.
                    ws.unsent.soon = None;
                    if let Some(left) = ws.unwritten_chats(cx) {
                        cx.background_spawn(async move { left.save() }).detach();
                    }
                });
            }));
        };
        cx.subscribe(chat, heeds).detach();
    }

    fn pane_of_chat(&self, chat: &Entity<ChatView>) -> Option<PaneId> {
        self.chats.iter().find(|(_, its)| *its == chat).map(|(&pane, _)| pane)
    }

    /// The conversation of the chat in pane `pane`.
    pub(super) fn talk_of(&self, pane: PaneId, cx: &App) -> Option<String> {
        let own = self.chats.get(&pane)?.read(cx).chat().session.clone();
        let agent = self.panes.get(&pane).map(|pane| &pane.agent);
        let known = agent.and_then(|a| a.remembered.as_ref().or(a.waits.as_ref()));
        own.or_else(|| known.map(|thread| thread.id.clone()))
    }

    fn unsent_in(&self, pane: PaneId, cx: &App) -> Option<Kept> {
        let chat = self.chats.get(&pane)?.read(cx);
        let what = chat.unsent(cx);
        (!what.is_empty()).then(|| Kept {
            pane: leaf_id(pane),
            agent: chat.agent().id.to_owned(),
            talk: self.talk_of(pane, cx),
            at: epoch_now_ms(),
            what,
        })
    }

    /// Pane `pane` closes: what was not sent in its chat waits for it, or for its conversation.
    pub(super) fn leave_unsent(&mut self, pane: PaneId, cx: &App) {
        if let Some(kept) = self.unsent_in(pane, cx) {
            self.unsent.loose.insert(0, kept);
            self.unsent.loose.truncate(100);
        }
    }

    /// What was not sent in the chats and is not on the disk yet.
    pub(super) fn unwritten_chats(&mut self, cx: &App) -> Option<Unwritten> {
        let mut all: Vec<Kept> = self.chats.keys().filter_map(|&p| self.unsent_in(p, cx)).collect();
        all.sort_by(|a, b| a.pane.cmp(&b.pane));
        all.extend(self.unsent.loose.iter().cloned());
        let open = self.shown_panes();
        self.unsent.unwritten(all, &open, cx)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_chat::engine::{Image, Message};
    use trunkr_chat::unsent::Unsent;
    use trunkr_core::shell::PaneLaunch;

    use super::*;
    use crate::config::TestKeystore;
    use crate::workspace::projects::tests::{change, folders, tab, window_in};

    /// The app on the data folder `data`, with a chat in its one pane in `folder`. The folder is
    /// asked about first, so no agent starts.
    pub(in crate::workspace) fn started<'a>(
        data: &Path,
        folder: &str,
        key: &Arc<SafeStorage>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, Entity<ChatView>, &'a mut VisualTestContext) {
        cx.update(|cx| cx.set_global(TestKeystore(key.clone())));
        let mut shop = tab(1, "1", folder, None);
        for (key, value) in [("chat", json!(true)), ("startCommand", json!("claude"))] {
            shop.tree.as_object_mut().unwrap().insert(key.into(), value);
        }
        let (view, cx) = window_in(data, json!([]), vec![shop], cx);
        change(&view, cx, |ws, window, cx| {
            ws.start_pane(1, chat(folder), window, cx);
            ws.begin_unsent(cx);
        });
        cx.run_until_parked();
        let shown = cx.update(|_, cx| view.read(cx).chat_in(1, cx)).expect("no chat");
        (view, shown, cx)
    }

    pub(in crate::workspace) fn chat(folder: &str) -> PaneLaunch {
        PaneLaunch {
            start_command: Some("claude".into()),
            cwd: Some(folder.into()),
            chat: true,
            ..PaneLaunch::default()
        }
    }

    pub(in crate::workspace) fn shop() -> (tempfile::TempDir, tempfile::TempDir, String) {
        let root = tempfile::tempdir().unwrap();
        let [folder] = folders(&root, ["shop"]);
        (root, tempfile::tempdir().unwrap(), folder)
    }

    fn words(message: &Message) -> &str {
        &message.text
    }

    /// WHEN the app ends and starts again THEN the draft with its picture and what waited to be sent
    /// are back in their chat, and none of it was on the disk in the clear.
    #[gpui::test]
    fn what_was_not_sent_outlasts_the_app(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, shown, first) = started(data.path(), &folder, &key, cx);
        let picture = Image { mime: "image/png".into(), base64: "QUFBQQ==".into(), path: None };
        first.update(|_, cx| {
            shown.update(cx, |chat, cx| {
                let draft = Message { images: vec![picture.clone()], ..Message::says("half a") };
                chat.takes_back(Unsent { draft, ..Unsent::default() }, 0, cx);
                chat.insert("sentence", cx);
                assert!(chat.tell("the next one", cx) && chat.tell("and another", cx));
            });
        });
        change(&view, first, |ws, _, cx| {
            ws.unwritten_chats(cx).expect("nothing to write").save();
            assert!(ws.unwritten_chats(cx).is_none(), "it is written twice");
        });
        // By itself, a moment after it changed.
        first.update(|_, cx| shown.update(cx, |chat, cx| chat.insert("of mine", cx)));
        first.run_until_parked();
        first.executor().advance_clock(SOON);
        first.run_until_parked();
        change(&view, first, |ws, _, cx| assert!(ws.unwritten_chats(cx).is_none()));
        let on_disk = std::fs::read_to_string(data.path().join(FILE)).unwrap();
        assert!(!on_disk.contains("sentence") && !on_disk.contains("another"));
        assert_eq!(std::fs::read_dir(data.path().join(PICTURES)).unwrap().count(), 1);

        let (view, shown, second) = started(data.path(), &folder, &key, cx);
        second.update(|_, cx| {
            let back = shown.read(cx).unsent(cx);
            assert_eq!(back.draft.text, "half a\nsentence\nof mine");
            assert_eq!(back.draft.images, [picture]);
            let waits: Vec<&str> = back.queue.iter().map(words).collect();
            assert_eq!(waits, ["the next one", "and another"]);
        });
        // All of it dropped, nothing stays behind.
        second.update(|_, cx| shown.update(cx, |chat, cx| chat.empties(cx)));
        change(&view, second, |ws, _, cx| {
            ws.unwritten_chats(cx).expect("nothing to write").save();
        });
        assert!(!data.path().join(FILE).exists());
        assert_eq!(std::fs::read_dir(data.path().join(PICTURES)).unwrap().count(), 0);
    }

    /// WHEN a tab closes with a draft in its chat THEN Undo brings both back.
    #[gpui::test]
    fn a_draft_comes_back_with_its_closed_tab(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, shown, cx) = started(data.path(), &folder, &key, cx);
        cx.update(|_, cx| shown.update(cx, |chat, cx| chat.insert("not yet sent", cx)));
        change(&view, cx, |ws, window, cx| {
            ws.close_tab_at(0, window, cx);
            assert!(ws.chats.is_empty());
        });
        cx.run_until_parked();
        change(&view, cx, |ws, window, cx| ws.reopen_tab(&super::super::ReopenTab, window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let back = ws.chats.values().next().expect("no chat came back").read(cx);
            assert_eq!(back.unsent(cx).draft.text, "not yet sent");
        });
    }

    /// WHEN a pane closed with a draft and the app starts again THEN a new pane that gets its name does
    /// not get the draft: that waits for its conversation.
    #[gpui::test]
    fn a_new_pane_gets_no_draft_of_a_closed_one(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let kept = Kept {
            pane: leaf_id(7),
            agent: "claude".into(),
            talk: Some("t-7".into()),
            at: epoch_now_ms(),
            what: Unsent { draft: Message::says("not yet sent"), ..Unsent::default() },
        };
        let sealed = key.encrypt_string(&to_json(&[kept])).unwrap();
        std::fs::write(data.path().join(FILE), sealed).unwrap();
        let (view, _, cx) = started(data.path(), &folder, &key, cx);
        change(&view, cx, |ws, _, cx| {
            // It is written so, too: the next start knows no better.
            ws.unwritten_chats(cx).expect("nothing to write").save();
            assert_eq!(ws.unsent.take(&leaf_id(7), "claude", None), None);
            let back = ws.unsent.take(&leaf_id(7), "claude", Some("t-7"));
            assert_eq!(back.expect("it is gone").what.draft.text, "not yet sent");
        });
    }

    /// WHEN a chat shows as a terminal THEN what was not sent waits until it is a chat again.
    #[gpui::test]
    fn a_draft_waits_while_its_pane_is_a_terminal(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let (view, shown, cx) = started(data.path(), &folder, &key, cx);
        cx.update(|_, cx| shown.update(cx, |chat, cx| chat.insert("not yet sent", cx)));
        change(&view, cx, |ws, window, cx| {
            // An agent that cannot be a chat stands for the terminal: none starts here.
            let launch = PaneLaunch { start_command: Some("trunkr-none".into()), ..chat(&folder) };
            ws.start_pane(1, launch, window, cx);
            assert!(ws.chats.is_empty());
            ws.start_pane(1, chat(&folder), window, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let back = view.read(cx).chat_in(1, cx).expect("no chat").read(cx);
            assert_eq!(back.unsent(cx).draft.text, "not yet sent");
        });
    }

    /// WHEN a file is none of ours THEN it is moved aside and what is written now is kept; WHEN
    /// there is no key to read it THEN nothing is written over it.
    #[gpui::test]
    fn what_cannot_be_read_is_not_written_over(cx: &mut TestAppContext) {
        let (_root, data, folder) = shop();
        let key = Arc::new(SafeStorage::with_random_key());
        let other = SafeStorage::with_random_key().encrypt_string("{}").unwrap();
        let file = data.path().join(FILE);
        std::fs::write(&file, &other).unwrap();
        let (view, shown, cx) = started(data.path(), &folder, &key, cx);
        assert_eq!(std::fs::read_to_string(file.with_extension("bad")).unwrap(), other);
        cx.update(|_, cx| shown.update(cx, |chat, cx| chat.insert("new", cx)));
        change(&view, cx, |ws, _, cx| ws.unwritten_chats(cx).expect("nothing to write").save());
        assert!(file.exists());
        change(&view, cx, |ws, _, cx| {
            cx.remove_global::<TestKeystore>();
            ws.unsent = Unsents::default();
            ws.begin_unsent(cx);
            assert!(ws.unwritten_chats(cx).is_none());
        });
    }
}
