//! Unsaved text when the system ends the app: a log-off or a shutdown asks nobody and does not wait.
//! What every document has unsaved then goes into one file of the data folder, sealed with the
//! keystore's key, as a file somebody edits may hold secrets; without a keystore nothing is written.
//! The next start offers it again, one text after the other ([`trunkr_core::unsaved`]). A text
//! stays in the file until the user opened it or discarded it. A quit that asked first writes
//! nothing: what is unsaved then, the user let go.

use std::io;
use std::path::PathBuf;

use gpui::{App, ClipboardItem, Context, Window};
use trunkr_config::atomic::write_atomic;
use trunkr_core::sftp::visible_name;
use trunkr_core::unsaved::{At, Unsaved, parse, to_json, together};
use trunkr_core::workspace_files::Unreadable;
use trunkr_sftp::text::NotOpened;
use trunkr_ui::confirm;

use super::Workspace;
use super::messages::Message;
use super::side_panel::SideTab;
use crate::editor_dialogs::unreadable;

const FILE: &str = "unsaved.sealed";
/// The message that offers one.
const OFFER: &str = "unsaved";
const TITLE: &str = "Unsaved changes from last time";

/// Why a text is not back in its editor, for the line of its message.
pub(crate) struct NotBack {
    why: String,
    /// Another try cannot help: the text can only be copied.
    for_good: bool,
}

impl NotBack {
    pub(crate) fn for_now(why: impl Into<String>) -> NotBack {
        NotBack { why: why.into(), for_good: false }
    }

    pub(crate) fn for_good(why: impl Into<String>) -> NotBack {
        NotBack { why: why.into(), for_good: true }
    }

    /// Its editor has another unsaved text, `open`.
    pub(crate) fn after(open: &str) -> NotBack {
        NotBack::for_now(format!("save “{}” first", visible_name(open)))
    }

    /// Its file does not open.
    pub(crate) fn unread(no: NotOpened) -> NotBack {
        let for_good = no.why != Unreadable::Error;
        let why = no.message.map(|why| visible_name(&why));
        NotBack { why: why.unwrap_or_else(|| unreadable(no.why).into()), for_good }
    }
}

/// Hears once whether a text is back in its editor.
pub(crate) type Done = Box<dyn FnOnce(Result<(), NotBack>, &mut App)>;

/// What the last run left.
#[derive(Default)]
pub(super) struct Left {
    /// Neither opened nor discarded yet.
    texts: Vec<Unsaved>,
    /// There is a file, and its key was out of reach as the app started.
    unread: bool,
}

fn file(cx: &App) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|folder| folder.join(FILE))
}

impl Workspace {
    /// The app ends. Unless the user was asked, what is unsaved is kept for the next start, before
    /// anything else is written: the system gives little time.
    pub(super) fn keep_unsaved(&mut self, cx: &mut Context<Self>) {
        if self.quit.under_way {
            return;
        }
        let new = self.unsaved_texts(cx);
        if new.is_empty() {
            return;
        }
        if self.left.unread {
            self.read_left(cx);
        }
        let (texts, left_out) = together(new, std::mem::take(&mut self.left.texts));
        if left_out > 0 {
            log::error!("{left_out} unsaved text(s) are too long to keep for the next start");
        }
        self.left.texts = texts;
        self.write_left(cx);
    }

    /// The text of all that [`Workspace::unsaved_docs`] names.
    fn unsaved_texts(&self, cx: &App) -> Vec<Unsaved> {
        let file = self.files.as_ref().and_then(|files| files.read(cx).unsaved_text(cx));
        let note = self.memory.as_ref().and_then(|memory| memory.read(cx).unsaved_text(cx));
        let sftp = self.sftp_window().and_then(|w| w.read(cx).ok()?.unsaved_text(cx));
        let placed = self.sftp_view.as_ref().and_then(|v| v.read(cx).unsaved_text(cx));
        let forward = self.unsaved_forward_text(cx);
        file.into_iter().chain(note).chain(sftp).chain(placed).chain(forward).collect()
    }

    fn write_left(&self, cx: &App) {
        let Some(file) = file(cx) else { return };
        let written = if self.left.texts.is_empty() {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                removed => removed,
            }
        } else {
            let Some(keystore) = crate::config::keystore(true, cx) else {
                return log::error!("no keystore: the unsaved text is not kept");
            };
            let sealed = keystore.encrypt_string(&to_json(&self.left.texts));
            sealed.map_err(io::Error::other).and_then(|text| write_atomic(&file, text.as_bytes()))
        };
        if let Err(e) = written {
            log::error!("the unsaved text could not be kept: {e}");
        }
    }

    fn read_left(&mut self, cx: &App) {
        self.left = Left::default();
        let sealed = file(cx).and_then(|file| std::fs::read_to_string(file).ok());
        // The keystore only for a file: off Windows, opening it asks the system.
        let Some(sealed) = sealed else { return };
        let Some(keystore) = crate::config::keystore(false, cx) else {
            self.left.unread = true;
            return log::warn!("no keystore: the unsaved text of the last run stays unread");
        };
        let texts = keystore.decrypt_string(&sealed).ok().and_then(|text| parse(&text));
        match texts {
            Some(texts) => self.left.texts = texts,
            None => log::warn!("the unsaved text of the last run could not be read"),
        }
    }

    /// At the start: what the last run left is offered again.
    pub(super) fn offer_unsaved(&mut self, cx: &mut Context<Self>) {
        self.read_left(cx);
        self.offer_left(None, cx);
    }

    /// Offers the first text left. `no`: why it did not open.
    fn offer_left(&mut self, no: Option<NotBack>, cx: &mut Context<Self>) {
        let Some(first) = self.left.texts.first() else { return };
        let name = visible_name(&first.name());
        let line = match (&no, self.left.texts.len()) {
            (Some(no), _) => format!("{name}: {}", no.why),
            (None, 1) => name,
            (None, all) => format!("{name} (1 of {all})"),
        };
        let place = visible_name(&first.place());
        let why = format!("{place}\nClosed without an answer, it comes again at the next start.");
        let m = Message::news(TITLE, line).why(why).stays(OFFER);
        let m = match no.is_some_and(|no| no.for_good) {
            true => m.action("Copy text", Self::copy_left),
            false => m.action("Open", Self::open_left),
        };
        self.say(m.or("Discard", Self::discard_left), cx);
    }

    /// The first text left is open or discarded: the next one's turn.
    fn left_done(&mut self, text: &Unsaved, cx: &mut Context<Self>) {
        self.left.texts.retain(|left| left != text);
        self.write_left(cx);
        self.offer_left(None, cx);
    }

    fn open_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.left.texts.first().cloned() else { return };
        let (ws, opened) = (cx.weak_entity(), text.clone());
        let done: Done = Box::new(move |back, cx| {
            // It may end within this very update.
            cx.defer(move |cx| {
                let _ = ws.update(cx, |ws, cx| match back {
                    Ok(()) => ws.left_done(&opened, cx),
                    Err(no) => ws.offer_left(Some(no), cx),
                });
            });
        });
        let tab = match &text.at {
            At::File { .. } => SideTab::Files,
            At::Note { .. } => SideTab::Memory,
            At::Sftp { .. } => return self.put_back_in_sftp(text, window, cx, done),
            At::Forward { .. } => return done(self.put_back_forward(&text, window, cx), cx),
        };
        if !self.bring_tab(tab, window, cx) {
            return self.offer_left(None, cx);
        }
        // The panel hears at once where the user is, not at the next frame: it goes back there once
        // the text is saved.
        self.side.drawn.insert(tab);
        let context = self.side_context(tab);
        match (&self.files, &self.memory) {
            (Some(files), _) if tab == SideTab::Files => {
                files.clone().update(cx, |p, cx| p.put_back(text, &context, window, cx, done));
            }
            (_, Some(memory)) if tab == SideTab::Memory => {
                let memory = memory.clone();
                let back = memory.update(cx, |p, cx| p.put_back(&text, &context, window, cx));
                done(back, cx);
            }
            _ => {}
        }
    }

    fn copy_left(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.left.texts.first() else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(text.text.clone()));
        self.offer_left(Some(NotBack::for_good("copied")), cx);
    }

    fn discard_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.left.texts.first().cloned() else { return };
        let ws = cx.weak_entity();
        let body =
            format!("What you typed in “{}” is gone for good then.", visible_name(&text.name()));
        let title = "Discard unsaved changes?";
        confirm(window, cx, title, body, "Discard", "Cancel", move |yes, _, cx| {
            let _ = ws.update(cx, |ws, cx| match yes {
                true => ws.left_done(&text, cx),
                false => ws.offer_left(None, cx),
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::file_stamp::FileStamp;
    use trunkr_core::ssh::SshRef;
    use trunkr_core::text_eol::Eol;
    use trunkr_secrets::SafeStorage;

    use super::*;
    use crate::config::TestKeystore;
    use crate::editor_dialogs::{CHANGED_SINCE, GONE_SINCE};
    use crate::files_panel::doc::FileDoc;
    use crate::workspace::projects::tests::{change, folders, tab, window_in};

    /// The app on the data folder `data`, with the project in `folder` in front.
    fn started<'a>(
        data: &Path,
        folder: &str,
        key: Option<&Arc<SafeStorage>>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        if let Some(key) = key {
            cx.update(|cx| cx.set_global(TestKeystore(key.clone())));
        }
        let grid = json!({"rows": 1, "cols": 1});
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": folder, "grid": grid}]);
        let (view, cx) = window_in(data, entries, vec![tab(1, "1", folder, None)], cx);
        change(&view, cx, |ws, _, cx| {
            ws.start_autosave(cx);
            ws.offer_unsaved(cx);
        });
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn click(selector: String, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector.clone().leak());
        let at = at.unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// A click on the message's main button, or the quieter one beside it.
    fn answer(view: &Entity<Workspace>, or: bool, cx: &mut VisualTestContext) {
        let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no message");
        click(format!("button:message-{}-{id}", if or { "or" } else { "action" }), cx);
    }

    fn doc(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<FileDoc> {
        cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test())
    }

    /// `text` typed at the start of the project's file `file`.
    fn typed(view: &Entity<Workspace>, file: &str, text: &str, cx: &mut VisualTestContext) {
        change(view, cx, |ws, window, cx| {
            let id = ws.files_id(1).unwrap();
            ws.open_path(1, &id, file.into(), None, None, window, cx);
        });
        doc(view, cx).update(cx, |doc, cx| {
            assert_eq!(doc.path(), Some(file));
            doc.type_text(text, cx);
        });
        cx.run_until_parked();
    }

    fn save(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let doc = doc(view, cx);
        doc.update_in(cx, |doc, window, cx| doc.save_then(window, cx, |_, _| {}));
        cx.run_until_parked();
    }

    fn offered(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let said = view.read(cx).messages();
            assert!(said.iter().all(|(title, _)| title == TITLE), "{said:?}");
            said.into_iter().map(|(_, line)| line).collect()
        })
    }

    /// A project with one file, a data folder and a key.
    fn shop(text: &str) -> (tempfile::TempDir, tempfile::TempDir, String, Arc<SafeStorage>) {
        let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [shop] = folders(&root, ["shop"]);
        std::fs::write(Path::new(&shop).join("a.txt"), text).unwrap();
        (root, data, shop, Arc::new(SafeStorage::with_random_key()))
    }

    /// The system ends the app with text typed into a file: the next start offers it, and it is in
    /// the editor again as it was, unsaved. In between it stands nowhere in the clear, and the file
    /// is as it was.
    #[gpui::test]
    fn what_was_not_saved_as_the_app_was_ended_is_offered_again(
        run: &mut TestAppContext,
        next: &mut TestAppContext,
    ) {
        let (_root, data, shop, key) = shop("one\r\ntwo\r\n");
        let (kept, file) = (data.path().join(FILE), Path::new(&shop).join("a.txt"));
        let (view, cx) = started(data.path(), &shop, Some(&key), run);
        assert_eq!(offered(&view, cx), Vec::<String>::new());
        typed(&view, "a.txt", "password ", cx);
        cx.cx.quit();
        let sealed = std::fs::read_to_string(&kept).expect("nothing was kept");
        assert!(!sealed.contains("password") && !sealed.contains("a.txt"), "{sealed}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\r\ntwo\r\n");

        let (view, cx) = started(data.path(), &shop, Some(&key), next);
        assert_eq!(offered(&view, cx), ["a.txt"]);
        answer(&view, false, cx);
        let doc = doc(&view, cx);
        cx.update(|_, cx| {
            assert_eq!(doc.read(cx).path(), Some("a.txt"));
            assert_eq!(doc.read(cx).text(cx), "password one\ntwo\n");
            assert_eq!(view.read(cx).unsaved_docs(cx), ["a.txt"]);
        });
        assert_eq!(offered(&view, cx), Vec::<String>::new());
        assert!(!kept.exists(), "it would be offered once more");
        save(&view, cx);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "password one\r\ntwo\r\n");
    }

    /// The app ends and starts again on the same folders, with `between` done meanwhile, and the
    /// text is opened.
    fn opened_after<'a>(
        data: &Path,
        shop: &str,
        key: &Arc<SafeStorage>,
        between: impl FnOnce(&Path),
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (view, first) = started(data, shop, Some(key), cx);
        typed(&view, "a.txt", "mine ", first);
        change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));
        between(&Path::new(shop).join("a.txt"));
        let (view, cx) = started(data, shop, Some(key), cx);
        answer(&view, false, cx);
        let doc = doc(&view, cx);
        cx.update(|_, cx| assert_eq!(doc.read(cx).text(cx), "mine one\n"));
        (view, cx)
    }

    /// Somebody else wrote the file in the meantime: said over the text, and a save asks first.
    #[gpui::test]
    fn a_file_that_changed_since_is_not_written_over_unasked(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let theirs = |file: &Path| std::fs::write(file, "theirs, and longer\n").unwrap();
        let (view, cx) = opened_after(data.path(), &shop, &key, theirs, cx);
        let lines = crate::workspace::projects::tests::shown(cx);
        assert!(lines.iter().any(|line| line == CHANGED_SINCE), "{lines:?}");
        save(&view, cx);
        let on_disk = std::fs::read_to_string(Path::new(&shop).join("a.txt")).unwrap();
        assert_eq!(on_disk, "theirs, and longer\n");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// The file is gone in the meantime: a save makes it again.
    #[gpui::test]
    fn a_file_that_is_gone_since_is_made_again(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let gone = |file: &Path| std::fs::remove_file(file).unwrap();
        let (view, cx) = opened_after(data.path(), &shop, &key, gone, cx);
        let lines = crate::workspace::projects::tests::shown(cx);
        assert!(lines.iter().any(|line| line == GONE_SINCE), "{lines:?}");
        save(&view, cx);
        let on_disk = std::fs::read_to_string(Path::new(&shop).join("a.txt")).unwrap();
        assert_eq!(on_disk, "mine one\n");
    }

    /// A quit that asked lets go of what the user agreed to lose, and a run without a keystore
    /// writes nothing in the clear.
    #[gpui::test]
    fn nothing_is_kept_of_an_agreed_quit_or_without_a_keystore(
        agreed: &mut TestAppContext,
        keyless: &mut TestAppContext,
    ) {
        let (_root, data, shop, key) = shop("one\n");
        for (key, cx) in [(Some(&key), agreed), (None, keyless)] {
            let (view, cx) = started(data.path(), &shop, key, cx);
            typed(&view, "a.txt", "mine ", cx);
            if key.is_some() {
                change(&view, cx, |ws, _, cx| ws.quit_now(false, cx));
            }
            cx.cx.quit();
            assert!(!data.path().join(FILE).exists(), "with a key: {}", key.is_some());
        }
    }

    /// A text stays until it was opened or discarded, over several starts and beside a newer one;
    /// Discard asks, as there is no way back.
    #[gpui::test]
    fn a_text_stays_until_the_user_took_or_dropped_it(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        std::fs::write(Path::new(&shop).join("b.txt"), "two\n").unwrap();
        let (view, first) = started(data.path(), &shop, Some(&key), cx);
        typed(&view, "a.txt", "mine ", first);
        change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));

        let (view, second) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, second), ["a.txt"]);
        // No answer, and more is typed.
        typed(&view, "b.txt", "more ", second);
        change(&view, second, |ws, _, cx| ws.keep_unsaved(cx));

        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["b.txt (1 of 2)"]);
        answer(&view, false, cx);
        assert_eq!(offered(&view, cx), ["a.txt"]);
        // Its editor has the other text, which is not saved: nothing gives way.
        answer(&view, false, cx);
        assert_eq!(offered(&view, cx), ["a.txt: save \u{201c}b.txt\u{201d} first"]);
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx))
        };
        for (keys, left) in [("escape", 1), ("tab enter", 0)] {
            answer(&view, true, cx);
            assert_eq!(asked(cx).as_deref(), Some("Discard unsaved changes?"));
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert_eq!((asked(cx), offered(&view, cx).len()), (None, left), "{keys}");
            assert_eq!(data.path().join(FILE).exists(), left > 0, "{keys}");
        }
    }

    /// A file of the SFTP window is offered there again. One on a server that does not answer stays,
    /// and says why.
    #[gpui::test]
    fn a_file_of_the_sftp_window_comes_back_there(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let (view, first) = started(data.path(), &shop, Some(&key), cx);
        let file = Path::new(&shop).join("a.txt").to_string_lossy().into_owned();
        change(&view, first, |ws, window, cx| ws.open_sftp_to(None, window, cx));
        let sftp = first.update(|_, cx| view.read(cx).sftp_window()).unwrap();
        sftp.update(first, |w, window, cx| w.edit_for_test(file, window, cx)).unwrap();
        first.run_until_parked();
        sftp.update(first, |w, _, cx| w.type_for_test("mine ", cx)).unwrap();
        change(&view, first, |ws, _, cx| {
            ws.keep_unsaved(cx);
            let server = (SshRef::Profile { id: "gone".into() }, "build-box".to_owned());
            let at = At::Sftp { server: Some(server), path: "/etc/hosts".into() };
            let (text, seen) = ("theirs".to_owned(), FileStamp::Absent);
            ws.left.texts.push(Unsaved { at, text, seen, eol: Eol::Lf, bom: false });
            ws.write_left(cx);
        });

        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["a.txt (1 of 2)"]);
        answer(&view, false, cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_window()).expect("no SFTP window");
        let text = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| sftp.read(cx).unwrap().unsaved_text(cx)).map(|was| was.text)
        };
        assert_eq!(text(cx).as_deref(), Some("mine one\n"));
        assert_eq!(offered(&view, cx), ["hosts"]);
        answer(&view, false, cx);
        assert_eq!(offered(&view, cx), ["hosts: save \u{201c}a.txt\u{201d} first"]);
        // The window goes with its text: the server is asked, which is none.
        sftp.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        answer(&view, false, cx);
        let said = offered(&view, cx);
        assert!(said.len() == 1 && said[0].starts_with("hosts: "), "{said:?}");
        assert!(!said[0].contains("a.txt"), "{said:?}");
        assert!(data.path().join(FILE).exists());
    }

    /// A port forward that was being changed is in Settings' editor again.
    #[gpui::test]
    fn a_port_forward_comes_back_to_settings(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let ssh = json!({"kind": "config-host", "host": "example"});
        let stored = json!({"id": "f1", "name": "DB", "kind": "local", "port": 8080, "host": "db",
            "hostPort": 5432, "ssh": ssh});
        let mut draft = stored.clone();
        draft["name"] = "Database".into();
        draft["port"] = "80x".into();
        let was = Unsaved {
            at: At::Forward { id: Some("f1".into()), stored: stored.clone() },
            text: draft.to_string(),
            seen: FileStamp::Absent,
            eol: Eol::Lf,
            bom: false,
        };
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        cx.update(|_, cx| crate::config::set_setting(cx, "portForwards", json!([stored])));
        change(&view, cx, |ws, _, cx| {
            ws.left.texts = vec![was.clone()];
            ws.write_left(cx);
            ws.offer_unsaved(cx);
        });
        assert_eq!(offered(&view, cx), ["Database"]);
        answer(&view, false, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.unsaved_docs(cx), ["Database"]);
            assert_eq!(ws.unsaved_forward_text(cx), Some(was.clone()));
        });
        assert!(!data.path().join(FILE).exists());
    }
}
