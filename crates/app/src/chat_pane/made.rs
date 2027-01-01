//! The pages of a conversation on their way into the list of all pages ([`crate::page_store`]): each as
//! soon as it is whole, whether anybody sees it or not, and once more as a conversation is read again,
//! which adds what the list does not have. And the way back from that list to the answer.

use gpui::Context;
use trunkr_chat::model::{Chat, Entry, Kind, Phase};
use trunkr_chat::page;
use trunkr_chat::pages::{Page, Writer, entry_with, written_in};
use trunkr_ui::chrome;

use super::ChatView;
use crate::page_store::{are_on, store};

/// How far the conversation was looked through.
#[derive(Default)]
pub(super) struct Made {
    /// Entries up to this one were.
    upto: u64,
    /// The entry the agent is still writing, and where its last line began as it was looked at.
    open: (u64, usize),
    /// The conversation it goes on with, until the agent says that itself.
    talk: Option<String>,
}

impl Made {
    /// A start of the chat, in conversation `talk` if it goes on with one: the entries are counted
    /// anew.
    pub fn new(talk: Option<String>) -> Made {
        Made { talk, ..Made::default() }
    }

    /// The entries of the agent's answers that came to their end since the last look.
    fn ended<'a>(&mut self, chat: &'a Chat) -> Vec<&'a Entry> {
        let all = chat.thread.entries();
        let new = &all[all.partition_point(|entry| entry.id <= self.upto)..];
        let writes = |entry: &&Entry| !matches!(entry.kind, Kind::Text { open: true, .. });
        let ended: Vec<&Entry> = new.iter().take_while(writes).collect();
        self.upto = ended.last().map_or(self.upto, |entry| entry.id);
        ended
    }

    /// The answer the agent is still writing, where one more page of it may be whole since the last
    /// look: it can be opened from then on. Asked at every word, so only what is new is looked at.
    fn still_written<'a>(&mut self, chat: &'a Chat) -> Option<&'a Entry> {
        let all = chat.thread.entries();
        let entry = all.get(all.partition_point(|entry| entry.id <= self.upto))?;
        let Kind::Text { text, open: true } = &entry.kind else { return None };
        let from = if self.open.0 == entry.id { self.open.1 } else { 0 };
        let new = text.get(from..).unwrap_or(text);
        self.open = (entry.id, text.rfind('\n').map_or(0, |at| at + 1));
        let fence = new.contains("```") || new.contains("~~~");
        (fence && page::count(text) > 0).then_some(entry)
    }
}

impl ChatView {
    /// Which conversation it is, as far as that is known.
    pub(crate) fn talk_id(&self) -> Option<&str> {
        self.chat().session.as_deref().or(self.made.talk.as_deref())
    }

    /// It has the conversation `id`, in a test.
    #[cfg(test)]
    pub(crate) fn is_talk(&mut self, id: &str) {
        self.made.talk = Some(id.to_owned());
    }

    /// Its agent has answered `text`, in a test.
    #[cfg(test)]
    pub(crate) fn has_answered(&mut self, text: &str, cx: &mut Context<Self>) {
        let mut agent = Box::new(trunkr_chat::engine::Starting::default());
        let chat = trunkr_chat::engine::Engine::chat_mut(&mut *agent);
        chat.phase = Phase::Ready;
        chat.thread.push(Some(1000), "", Kind::Text { text: text.to_owned(), open: false });
        self.talk = trunkr_chat::talk::Talk::new(agent);
        self.changed(cx);
    }

    /// Has the pages listed that were written since the last look. Those of a subagent are not the
    /// answer's.
    pub(super) fn note_pages(&mut self, cx: &mut Context<Self>) {
        // While it is read again it comes in pieces, whose last page is not the newest.
        if self.chat().phase == Phase::Starting {
            return;
        }
        let Some(talk) = self.talk_id().map(str::to_owned) else { return };
        let ended = self.made.ended(self.talk.chat());
        let still = self.made.still_written(self.talk.chat());
        if !are_on(cx) {
            return;
        }
        let pages: Vec<_> = ended
            .into_iter()
            .chain(still)
            .filter_map(|entry| match &entry.kind {
                Kind::Text { text, .. } => Some(written_in(text, entry.at)),
                _ => None,
            })
            .flatten()
            .collect();
        if pages.is_empty() {
            return;
        }
        let css = self.stills.css(chrome(cx));
        store(cx).read(cx).note(self.writer(talk), pages, css);
    }

    fn writer(&self, talk: String) -> Writer {
        Writer {
            agent: self.agent.id.to_owned(),
            conversation: Some(talk),
            folder: self.folder.to_string_lossy().into_owned(),
        }
    }

    /// The page in `file` as an answer here has it, where no list has it: the user took it out.
    pub(crate) fn page_of_answer(&self, file: &str) -> Option<Page> {
        let told = self.stills.told(file)?;
        Some(Page::unlisted(&self.writer(self.talk_id()?.to_owned()), told))
    }

    /// Brings the last answer with the page in `file` into view. `false`: it is not in what there is
    /// of the conversation.
    pub(crate) fn reveal_page(&mut self, file: &str, cx: &mut Context<Self>) -> bool {
        let Some(entry) = entry_with(&self.chat().thread, file) else { return false };
        if self.place.is_some() {
            self.go_to(None, cx);
        }
        let there = self.reveal(entry).is_some();
        if let Some(key) = self.page_in(entry, file).filter(|_| are_on(cx)) {
            self.find_page(key, cx);
        } else if there {
            self.light(entry, cx);
        }
        cx.notify();
        there
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{AppContext as _, Entity, TestAppContext};
    use trunkr_chat::engine::{Engine, Starting};
    use trunkr_chat::page::file_name;
    use trunkr_chat::talk::Talk;

    use super::*;

    fn page(html: &str) -> String {
        format!("Look:\n```html page Map\n{html}\n```\n")
    }

    /// The agent has said `texts`; `open`: it is still at the last one.
    fn says(
        view: &Entity<ChatView>,
        texts: &[String],
        open: bool,
        session: Option<&str>,
        cx: &mut TestAppContext,
    ) {
        view.update(cx, |view, cx| {
            let mut agent = Box::new(Starting::default());
            let chat = agent.chat_mut();
            (chat.phase, chat.session) = (Phase::Ready, session.map(str::to_owned));
            for (n, text) in texts.iter().enumerate() {
                let open = open && n + 1 == texts.len();
                chat.thread.push(Some(1000), "", Kind::Text { text: text.clone(), open });
            }
            view.talk = Talk::new(agent);
            view.changed(cx);
        });
        cx.run_until_parked();
    }

    /// The files of the pages there are, by page.
    fn listed(cx: &mut TestAppContext) -> Vec<Vec<String>> {
        cx.update(|cx| {
            let store = store(cx).read(cx);
            let files = |p: &trunkr_chat::pages::Page| {
                p.versions().iter().map(|v| v.file.clone()).collect()
            };
            store.pages().all().into_iter().map(files).collect()
        })
    }

    fn chat(data: &Path, cx: &mut TestAppContext) -> Entity<ChatView> {
        cx.executor().allow_parking();
        let config = crate::config::load_isolated(data);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
        });
        let claude = trunkr_core::agents::find("claude").unwrap();
        cx.new(|cx| ChatView::new(claude, data.join("shop"), None, 13.0, cx))
    }

    /// WHEN a page of an answer is whole THEN it is in the list with who wrote it, though nobody has
    /// looked at it and the agent is still at that answer; the same title again is its next version,
    /// and the conversation read again adds nothing.
    #[gpui::test]
    fn an_answers_pages_are_listed_as_they_are_whole(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let view = chat(dir.path(), cx);
        let [one, two] = ["1", "2"].map(page);
        let files = ["1", "2"].map(|html| file_name("Map", html));
        let end = one.find("\n```\n").unwrap();
        for part in [&one[..end], &one[..end + 1], &one[..end + 3]] {
            says(&view, &[part.to_owned()], true, Some("talk-1"), cx);
            assert!(listed(cx).is_empty(), "the agent is still at it: {part:?}");
        }
        says(&view, &[format!("{one}And now")], true, Some("talk-1"), cx);
        assert_eq!(listed(cx), [files[..1].to_vec()], "the user can open it");
        says(&view, std::slice::from_ref(&one), false, Some("talk-1"), cx);
        assert_eq!(listed(cx), [files[..1].to_vec()]);
        says(&view, &[one.clone(), "Louder?".into(), two.clone()], false, Some("talk-1"), cx);
        assert_eq!(listed(cx), [files.to_vec()]);
        cx.update(|cx| {
            let store = store(cx).read(cx);
            let page = store.pages().all()[0].clone();
            assert_eq!((page.agent.as_str(), page.newest().at), ("claude", 1000));
            assert_eq!(page.conversation.as_deref(), Some("talk-1"));
            assert!(Path::new(&page.folder).ends_with("shop"));
            assert!(store.path_of(&files[0]).unwrap().is_file());
        });

        // The next start: the agent has not said yet which conversation it is.
        view.update(cx, |view, _| view.made = Made::new(Some("talk-1".into())));
        says(&view, &[one, two.clone()], false, None, cx);
        assert_eq!(listed(cx), [files.to_vec()]);
        view.update(cx, |view, cx| {
            assert!(view.reveal_page(&files[0], cx) && !view.reveal_page("map-0.html", cx));
        });

        view.update(cx, |view, _| view.made = Made::new(None));
        says(&view, &[two], false, None, cx);
        assert_eq!(listed(cx).len(), 1, "nobody knows whose it is");
    }
}
