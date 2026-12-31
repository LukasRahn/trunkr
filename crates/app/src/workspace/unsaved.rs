//! Unsaved text when the app ends without a word: a log-off or a shutdown asks nobody and does not
//! wait, a crash or a kill does not even tell. So what every document has unsaved goes into one file
//! of the data folder some seconds after it was typed, and as the system ends the app; sealed with
//! the keystore's key, as a file somebody edits may hold secrets; without a keystore nothing is
//! written. The next start offers it again, one text after the other ([`trunkr_core::unsaved`]).
//!
//! The file has what is unsaved now, and what earlier runs left until the user opened or discarded
//! it. What is saved or dropped goes from it, and all that the user let go with a quit that asked.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{App, AppContext as _, ClipboardItem, Context, Window};
use trunkr_config::atomic::write_atomic;
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::folder_move::{Moves, Past};
use trunkr_core::path_links::is_network_path;
use trunkr_core::sftp::visible_name;
use trunkr_core::unsaved::{At, Unsaved, parse, to_json, together};
use trunkr_core::workspace_files::Unreadable;
use trunkr_secrets::SafeStorage;
use trunkr_sftp::text::NotOpened;
use trunkr_ui::{confirm, flash};

use super::Workspace;
use super::memory::moved::NewNames;
use super::messages::Message;
use super::side_panel::SideTab;
use crate::config::AppConfig;
use crate::editor_dialogs::unreadable;
use crate::files_panel::moved::key_now;
use crate::files_panel::{pane_folder, pane_folder_key};

/// The second takes the text where another program holds the first: the next start reads both.
const FILES: [&str; 2] = ["unsaved.sealed", "unsaved-2.sealed"];
/// The message that offers one.
const OFFER: &str = "unsaved";
const TITLE: &str = "Unsaved changes from last time";
/// What says why one did not open while the next one is offered.
const NOT_OPENED: &str = "Unsaved changes did not open";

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

    /// Its file does not open. One that is gone does ([`crate::editor_dialogs::gone`]): what is
    /// missing here is the way to it, as a drive or its folder.
    pub(crate) fn unread(no: NotOpened) -> NotBack {
        if no.why == Unreadable::Missing {
            return NotBack::for_now("cannot be reached");
        }
        let for_good = no.why != Unreadable::Error;
        let why = no.message.map(|why| visible_name(&why));
        NotBack { why: why.unwrap_or_else(|| unreadable(no.why).into()), for_good }
    }
}

/// Hears once whether a text is back in its editor. Dropped unheard, it is not.
pub(crate) type Done = Box<dyn FnOnce(Result<(), NotBack>, &mut App)>;

/// What the last run left, and what this one has unsaved.
#[derive(Default)]
pub(super) struct Left {
    /// What this run has unsaved, as its file has it.
    typed: Vec<Unsaved>,
    /// The file could not take the last of it.
    failed: bool,
    /// Opened with the first text that is kept. `Some(None)`: there is none.
    keystore: Option<Option<Arc<SafeStorage>>>,
    /// How many times the file was written, or was to be.
    writes: u64,
    /// Which of them the file has.
    written: Arc<Mutex<u64>>,
    /// All that was read, the text offered next first.
    texts: Vec<Kept>,
    /// The files that nobody could look into yet: their key is out of reach, or another program
    /// holds them. They are not written over.
    unread: Vec<PathBuf>,
}

struct Kept {
    text: Unsaved,
    /// It is back in its editor, over this version, and not saved there yet: offered no more in this
    /// run.
    back: Option<Version>,
    /// Why it did not open the last time.
    no: Option<NotBack>,
}

impl Kept {
    fn new(text: Unsaved) -> Kept {
        Kept { text, back: None, no: None }
    }
}

/// What a text lies over: another version once it is saved, or its editor has another document. One
/// in Files is told by its version alone, also where its file is gone: the file, a folder over it
/// and the project's branch may get another name meanwhile. The others by their place too.
type Version = (FileStamp, Option<At>);

fn version(text: &Unsaved) -> Version {
    let is_file = matches!(text.at, At::File { .. });
    (text.seen, (!is_file).then(|| text.at.clone()))
}

/// `text`, just put back, as its editor among `now` has it. SFTP may have two: the one with this
/// very text, and of two with the same the one at its place.
fn in_its_editor<'a>(text: &Unsaved, now: &'a [Unsaved]) -> Option<&'a Unsaved> {
    let kind = std::mem::discriminant(&text.at);
    let mut kin = now.iter().filter(|now| std::mem::discriminant(&now.at) == kind);
    let mut same = kin.clone().filter(|now| now.text == text.text);
    let here = same.clone().find(|now| now.at == text.at);
    here.or_else(|| same.next()).or_else(|| kin.next_back())
}

impl Left {
    /// The text that is offered.
    fn next(&self) -> Option<&Kept> {
        self.texts.iter().find(|kept| kept.back.is_none())
    }

    /// `text` out of the list, to go behind the others.
    fn take(&mut self, text: &Unsaved) -> Option<Kept> {
        let at = self.texts.iter().position(|kept| kept.text == *text)?;
        Some(self.texts.remove(at))
    }
}

/// Moves the kept file aside, for whoever wants to look into it, never over an earlier one.
fn set_aside(file: &Path) -> io::Result<PathBuf> {
    let aside = trunkr_config::store::backup_path(file, "");
    std::fs::rename(file, &aside).map(|()| aside)
}

/// `at` once the folders have the names of `moves`, and Claude Code's those of `names`.
fn follow(at: &mut At, moves: &Moves, names: &NewNames) {
    match at {
        At::File { folder, .. } => *folder = key_now(moves, folder),
        At::Sftp { server: None, path } => *path = moves.now(path),
        At::Note { project, .. } => {
            if let Some(now) = names.now(project) {
                *project = now.to_owned();
            }
        }
        At::Sftp { .. } | At::Forward { .. } => {}
    }
}

/// `at`, whose folder got another name after the text was kept. One that is there is meant.
fn find_moved(at: &mut At, past: &Past) {
    let gone = |folder: &str| !is_network_path(folder) && !Path::new(folder).exists();
    match at {
        At::File { folder, .. } => {
            let dir = pane_folder(folder).map(|dir| dir.to_string_lossy().into_owned());
            if let Some(dir) = dir.filter(|dir| gone(dir)) {
                *folder = pane_folder_key(Path::new(&past.now(&dir, 0))).unwrap_or_default();
            }
        }
        At::Sftp { server: None, path } if gone(path) => *path = past.now(path, 0),
        // A note's is told by what is in it, when it is opened.
        At::Note { .. } | At::Sftp { .. } | At::Forward { .. } => {}
    }
}

fn past(cx: &App) -> Past {
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
    config.map(|config| Past::load(config, cfg!(windows))).unwrap_or_default()
}

fn files(cx: &App) -> Option<[PathBuf; 2]> {
    crate::config::data_dir(cx).map(|folder| FILES.map(|file| folder.join(file)))
}

/// The file as it is to be: all it has in one, for whichever thread writes it.
pub(super) struct Write {
    /// Those that can take it.
    files: Vec<PathBuf>,
    texts: Vec<Unsaved>,
    keystore: Option<Arc<SafeStorage>>,
    number: u64,
    written: Arc<Mutex<u64>>,
}

impl Write {
    /// Into the first of the files that takes it. The others go, as it has their texts too. Not over
    /// what was written after it.
    pub(super) fn run(mut self) -> io::Result<()> {
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        if *written > self.number {
            return Ok(());
        }
        if !self.texts.is_empty() {
            let keystore = self.keystore.ok_or_else(|| io::Error::other("no keystore"))?;
            let sealed =
                keystore.encrypt_string(&to_json(&self.texts)).map_err(io::Error::other)?;
            let mut last = io::Error::other("nobody could look into what is there");
            let taken = self.files.iter().position(|file| {
                write_atomic(file, sealed.as_bytes()).map_err(|e| last = e).is_ok()
            });
            self.files.remove(taken.ok_or(last)?);
        }
        *written = self.number;
        for file in self.files {
            if let Err(e) = std::fs::remove_file(&file)
                && e.kind() != io::ErrorKind::NotFound
            {
                log::error!("{}: not removed: {e}", file.display());
            }
        }
        Ok(())
    }
}

impl Workspace {
    /// The system ends the app. Unless the user was asked, what is unsaved is kept for the next
    /// start, before anything else is written: the system gives little time.
    pub(super) fn keep_unsaved(&mut self, cx: &mut Context<Self>) {
        if self.quit.under_way || self.unsaved_texts(cx).is_empty() {
            return;
        }
        let unread = std::mem::take(&mut self.left.unread);
        // One that is none of ours waits for the next start, which says so.
        let strange = self.read_left(unread, cx);
        self.left.unread.extend(strange);
        self.look_at_unsaved(cx);
        self.write_left(cx);
    }

    /// Every few seconds: what is unsaved now is to be in the file, and what is saved or dropped is
    /// not. `None`: the file has it so.
    pub(super) fn keep_typed(&mut self, cx: &App) -> Option<Write> {
        let write =
            (self.look_at_unsaved(cx) || self.left.failed).then(|| self.next_write(cx))??;
        // Without a keystore the last try is as the app ends.
        (write.keystore.is_some() || write.texts.is_empty()).then_some(write)
    }

    /// A document says it has nothing unsaved, or closed. Its text goes from the file at once: a
    /// kill a moment later offers nothing that is settled.
    pub(super) fn keep_settled(&mut self, cx: &mut Context<Self>) {
        if self.left.typed.is_empty() {
            return;
        }
        let Some(write) = self.keep_typed(cx) else { return };
        cx.spawn(async move |this, cx| {
            if let Err(e) = cx.background_spawn(async move { write.run() }).await {
                let _ = this.update(cx, |this, _| this.typed_not_kept(&e));
            }
        })
        .detach();
    }

    /// The file did not take what [`Workspace::keep_typed`] had for it: another try comes with the
    /// next look.
    pub(super) fn typed_not_kept(&mut self, e: &io::Error) {
        if !std::mem::replace(&mut self.left.failed, true) {
            log::error!("the unsaved text could not be kept: {e}");
        }
    }

    /// The same at once: a text went from its editor, or the user agreed to a quit that loses all.
    pub(super) fn settle_left(&mut self, cx: &App) {
        if self.look_at_unsaved(cx) {
            self.write_left(cx);
        }
    }

    /// Looks at what is unsaved now. A text of an earlier run that is back in its editor is settled
    /// once it is saved or dropped there, whatever was typed since. Whether the file is another now.
    fn look_at_unsaved(&mut self, cx: &App) -> bool {
        let now = if self.quit.under_way { Vec::new() } else { self.unsaved_texts(cx) };
        let there: Vec<Version> = now.iter().map(version).collect();
        let all = self.left.texts.len();
        self.left.texts.retain(|kept| kept.back.as_ref().is_none_or(|back| there.contains(back)));
        let another = self.left.texts.len() < all || now != self.left.typed;
        self.left.typed = now;
        another
    }

    /// The folders have the names `moves` gives them: what the last run left there is for them.
    pub(super) fn move_left(&mut self, moves: &Moves, names: &NewNames, cx: &App) {
        let was: Vec<At> = self.left.texts.iter().map(|kept| kept.text.at.clone()).collect();
        for kept in &mut self.left.texts {
            follow(&mut kept.text.at, moves, names);
            if let Some((_, Some(at))) = &mut kept.back {
                follow(at, moves, names);
            }
        }
        if self.left.texts.iter().zip(&was).any(|(kept, was)| kept.text.at != *was) {
            self.write_left(cx);
        }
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

    fn write_left(&mut self, cx: &App) {
        self.left.keystore = self.left.keystore.take().filter(Option::is_some);
        if let Some(Err(e)) = self.next_write(cx).map(Write::run) {
            self.typed_not_kept(&e);
        }
    }

    /// All that is to be kept, for the file. `None`: there is no data folder.
    fn next_write(&mut self, cx: &App) -> Option<Write> {
        let mut files: Vec<PathBuf> = files(cx)?.into();
        files.retain(|file| !self.left.unread.contains(file));
        let left = &mut self.left;
        // One that is back in its editor is kept as it is there now.
        let before = left.texts.iter().filter(|kept| kept.back.is_none());
        let before = before.map(|kept| kept.text.clone()).collect();
        let (texts, left_out) = together(left.typed.clone(), before);
        if left_out > 0 {
            log::error!("{left_out} unsaved text(s) are too long to keep for the next start");
        }
        if left.keystore.is_none() && !texts.is_empty() {
            left.keystore = Some(crate::config::keystore(true, cx));
        }
        left.writes += 1;
        left.failed = false;
        let (keystore, written) = (left.keystore.clone().flatten(), left.written.clone());
        Some(Write { files, texts, keystore, number: left.writes, written })
    }

    /// Reads what earlier runs left in `files`, behind what there is. Those that are none of ours,
    /// or not under this key, come back.
    fn read_left(&mut self, files: Vec<PathBuf>, cx: &App) -> Vec<PathBuf> {
        let mut strange = Vec::new();
        let past = past(cx);
        for file in files {
            let sealed = match std::fs::read_to_string(&file) {
                Ok(sealed) => Some(sealed),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => None,
                Err(e) => {
                    self.left.unread.push(file);
                    log::warn!("the unsaved text of the last run stays unread: {e}");
                    continue;
                }
            };
            // The keystore only for a file: off Windows, opening it asks the system.
            let Some(keystore) = crate::config::keystore(false, cx) else {
                self.left.unread.push(file);
                log::warn!("no keystore: the unsaved text of the last run stays unread");
                continue;
            };
            let text = sealed.and_then(|sealed| keystore.decrypt_string(&sealed).ok());
            let Some(texts) = text.and_then(|text| parse(&text)) else {
                log::warn!("{}: the unsaved text could not be read", file.display());
                strange.push(file);
                continue;
            };
            for mut text in texts {
                find_moved(&mut text.at, &past);
                if self.left.texts.iter().all(|kept| kept.text != text) {
                    self.left.texts.push(Kept::new(text));
                }
            }
        }
        strange
    }

    /// At the start: what earlier runs left is offered again. A file that cannot be read for good
    /// moves aside, which is said.
    pub(super) fn offer_unsaved(&mut self, cx: &mut Context<Self>) {
        self.left = Left::default();
        // What is in the second is the newer.
        let files = files(cx).into_iter().flatten().rev().collect();
        for file in self.read_left(files, cx) {
            let Ok(aside) = set_aside(&file).inspect_err(|e| log::error!("not moved: {e}")) else {
                self.left.unread.push(file);
                continue;
            };
            let name = aside.file_name().unwrap_or_default().to_string_lossy();
            let line = format!("Could not be read. The file is now “{name}”");
            self.say(Message::failed(TITLE, line).why(aside.to_string_lossy()), cx);
        }
        self.offer_left(cx);
    }

    /// Offers the next text left, or says why it did not open.
    fn offer_left(&mut self, cx: &mut Context<Self>) {
        let all = self.left.texts.iter().filter(|kept| kept.back.is_none()).count();
        let Some(Kept { text, no, .. }) = self.left.next() else { return };
        let name = visible_name(&text.name());
        let line = match (no, all) {
            (Some(no), _) => format!("{name}: {}", no.why),
            (None, 1) => name,
            (None, all) => format!("{name} (1 of {all})"),
        };
        let place = visible_name(&text.place());
        let why = format!("{place}\nClosed without an answer, it comes again at the next start.");
        let m = Message::news(TITLE, line).why(why).stays(OFFER).or("Discard", Self::discard_left);
        let m = match no {
            Some(no) if no.for_good => m.action("Copy text", Self::copy_left),
            Some(_) => m.or("Copy text", Self::copy_left).action("Open", Self::open_left),
            None => m.action("Open", Self::open_left),
        };
        self.say(m, cx);
    }

    /// `text` is back in its editor. The file has it until it is saved or dropped there.
    fn left_opened(&mut self, text: &Unsaved, cx: &mut Context<Self>) {
        let texts = self.unsaved_texts(cx);
        // In no editor: its file has the text already, and it is settled.
        let now = in_its_editor(text, &texts).unwrap_or(text);
        if let Some(kept) = self.left.texts.iter_mut().find(|kept| kept.text == *text) {
            kept.back = Some(version(now));
        }
        self.settle_left(cx);
        self.offer_left(cx);
    }

    /// `text` did not open: it steps behind the others, whose turn it is then.
    fn left_stays(&mut self, text: &Unsaved, no: NotBack, cx: &mut Context<Self>) {
        if let Some(mut kept) = self.left.take(text) {
            if self.left.next().is_some() {
                let line = format!("{}: {}", visible_name(&text.name()), no.why);
                self.say(Message::failed(NOT_OPENED, line), cx);
            }
            kept.no = Some(no);
            self.left.texts.push(kept);
        }
        self.offer_left(cx);
    }

    fn open_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One saved or dropped a moment ago goes first: where both files are gone, nothing tells it
        // from the one that takes its place in the editor.
        self.settle_left(cx);
        let Some(text) = self.left.next().map(|kept| kept.text.clone()) else { return };
        let tab = match &text.at {
            At::File { .. } => Some(SideTab::Files),
            At::Note { .. } => Some(SideTab::Memory),
            At::Sftp { .. } | At::Forward { .. } => None,
        };
        if tab.is_some_and(|tab| !self.bring_tab(tab, window, cx)) {
            return self.left_stays(&text, NotBack::for_now("choose a project first"), cx);
        }
        let (tells, told) = async_channel::bounded(1);
        let done: Done = Box::new(move |back, _| drop(tells.try_send(back)));
        let opened = text.clone();
        cx.spawn(async move |ws, cx| {
            // What was to open it may have closed meanwhile, and says nothing.
            let back = told.recv().await.unwrap_or(Err(NotBack::for_now("it was not opened")));
            let _ = ws.update(cx, |ws, cx| match back {
                Ok(()) => ws.left_opened(&opened, cx),
                Err(no) => ws.left_stays(&opened, no, cx),
            });
        })
        .detach();
        let Some(tab) = tab else {
            return match &text.at {
                At::Sftp { .. } => self.put_back_in_sftp(text, window, cx, done),
                _ => done(self.put_back_forward(&text, window, cx), cx),
            };
        };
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

    /// The copied text steps behind the others too, and stays until it is discarded.
    fn copy_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.left.next().map(|kept| kept.text.clone()) else { return };
        let Some(mut kept) = self.left.take(&text) else { return };
        if let Some(no) = &mut kept.no {
            no.why = "copied".into();
        }
        self.left.texts.push(kept);
        cx.write_to_clipboard(ClipboardItem::new_string(text.text));
        flash(window, cx, "Copied");
        self.offer_left(cx);
    }

    fn discard_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.left.next().map(|kept| kept.text.clone()) else { return };
        let ws = cx.weak_entity();
        let body =
            format!("What you typed in “{}” is gone for good then.", visible_name(&text.name()));
        let title = "Discard unsaved changes?";
        confirm(window, cx, title, body, "Discard", "Cancel", move |yes, _, cx| {
            let _ = ws.update(cx, |ws, cx| {
                if yes {
                    ws.left.texts.retain(|kept| kept.text != text);
                    ws.write_left(cx);
                }
                ws.offer_left(cx);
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
    use trunkr_core::ssh::SshRef;
    use trunkr_core::text_eol::Eol;
    use trunkr_secrets::SafeStorage;

    use super::*;
    use crate::config::TestKeystore;
    use crate::editor_dialogs::{CHANGED_SINCE, GONE_SINCE};
    use crate::files_panel::doc::FileDoc;
    use crate::workspace::projects::tests::{change, folders, tab, window_in};

    const FILE: &str = FILES[0];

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

    /// The buttons of the newest message by their labels, the main one last, and its id.
    fn buttons(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<String>, u64) {
        cx.update(|_, cx| {
            let shown = view.read(cx).messages.stack.visible();
            let card = shown.last().expect("no message");
            let all = card.or.iter().chain(&card.action);
            (all.map(|(label, _)| label.clone()).collect(), card.id)
        })
    }

    /// A click on the button `label` of the newest message.
    fn answer(view: &Entity<Workspace>, label: &str, cx: &mut VisualTestContext) {
        let (all, id) = buttons(view, cx);
        let at = all.iter().position(|own| own == label);
        let key = match at.unwrap_or_else(|| panic!("no {label} in {all:?}")) {
            at if at + 1 == all.len() => "action",
            0 => "or",
            _ => "or-too",
        };
        // Read before it is answered: no second click of the press before.
        crate::workspace::messages::tests::a_moment(cx);
        cx.executor().advance_clock(trunkr_ui::PRESS_REST);
        click(format!("button:message-{key}-{id}"), cx);
    }

    /// The next look at what is saved.
    fn a_while(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(super::super::AUTOSAVE_EVERY);
        cx.run_until_parked();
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
        said(view, TITLE, cx)
    }

    /// The lines of the messages called `title`; no other is there but those that say why one did not
    /// open.
    fn said(view: &Entity<Workspace>, title: &str, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let said = view.read(cx).messages();
            assert!(
                said.iter().all(|(title, _)| [TITLE, NOT_OPENED].contains(&&**title)),
                "{said:?}"
            );
            said.into_iter().filter(|(own, _)| own == title).map(|(_, line)| line).collect()
        })
    }

    /// The servers this device has: none of them can be reached.
    fn servers(list: serde_json::Value, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("sshProfiles".into(), list);
                c
            })
        });
        cx.run_until_parked();
    }

    /// `text` as it was typed at `at`.
    fn was(at: At, text: &str) -> Unsaved {
        Unsaved { at, text: text.into(), seen: FileStamp::Absent, eol: Eol::Lf, bom: false }
    }

    /// The last run left `texts`.
    fn leave(view: &Entity<Workspace>, texts: Vec<Unsaved>, cx: &mut VisualTestContext) {
        change(view, cx, |ws, _, cx| {
            ws.left.texts = texts.into_iter().map(Kept::new).collect();
            ws.write_left(cx);
            ws.offer_unsaved(cx);
        });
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
        crate::secret_clipboard::tests::quit(cx);
        let sealed = std::fs::read_to_string(&kept).expect("nothing was kept");
        assert!(!sealed.contains("password") && !sealed.contains("a.txt"), "{sealed}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\r\ntwo\r\n");

        let (view, cx) = started(data.path(), &shop, Some(&key), next);
        assert_eq!(offered(&view, cx), ["a.txt"]);
        answer(&view, "Open", cx);
        let doc = doc(&view, cx);
        cx.update(|_, cx| {
            assert_eq!(doc.read(cx).path(), Some("a.txt"));
            assert_eq!(doc.read(cx).text(cx), "password one\ntwo\n");
            assert_eq!(view.read(cx).unsaved_docs(cx), ["a.txt"]);
        });
        assert_eq!(offered(&view, cx), Vec::<String>::new());
        save(&view, cx);
        a_while(cx);
        assert!(!kept.exists(), "it would be offered once more");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "password one\r\ntwo\r\n");
    }

    /// What the file in `data` has now, by its names.
    fn kept_now(data: &Path, key: &SafeStorage) -> Vec<(String, String)> {
        let Ok(sealed) = std::fs::read_to_string(data.join(FILE)) else { return Vec::new() };
        let texts = parse(&key.decrypt_string(&sealed).unwrap()).unwrap();
        texts.into_iter().map(|text| (text.name(), text.text)).collect()
    }

    /// WHEN the app is killed or crashes some seconds after something was typed THEN the next start
    /// offers it; WHEN it was saved, dropped or typed on before that THEN nothing older is offered.
    #[gpui::test]
    fn what_was_typed_outlives_a_kill(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let is = |text: &str| vec![("a.txt".to_owned(), text.to_owned())];
        let (view, first) = started(data.path(), &shop, Some(&key), cx);
        typed(&view, "a.txt", "mine ", first);
        a_while(first);
        assert_eq!(kept_now(data.path(), &key), is("mine one\n"));
        let as_it_was = std::fs::metadata(data.path().join(FILE)).unwrap().modified().unwrap();
        a_while(first);
        let still = std::fs::metadata(data.path().join(FILE)).unwrap().modified().unwrap();
        assert_eq!(as_it_was, still, "it is written again for nothing");
        let doc_there = doc(&view, first);
        doc_there.update(first, |doc, cx| doc.type_text("more of ", cx));
        a_while(first);
        assert_eq!(kept_now(data.path(), &key), is("mine more of one\n"));
        assert_eq!(offered(&view, first), Vec::<String>::new(), "this run has it open");

        // It ends there without a word. The next one opens it, types on, and ends so too.
        let (view, second) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, second), ["a.txt"]);
        a_while(second);
        assert_eq!(kept_now(data.path(), &key), is("mine more of one\n"), "not answered yet");
        answer(&view, "Open", second);
        let doc_there = doc(&view, second);
        doc_there.update(second, |doc, cx| doc.type_text("yet ", cx));
        a_while(second);
        assert_eq!(kept_now(data.path(), &key), is("yet mine more of one\n"));

        for end in ["saved", "dropped"] {
            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            assert_eq!(offered(&view, cx), ["a.txt"], "{end}");
            answer(&view, "Open", cx);
            // It is kept as it stands in its editor before it is settled there.
            a_while(cx);
            assert_eq!(kept_now(data.path(), &key).len(), 1, "{end}");
            match end {
                "saved" => save(&view, cx),
                _ => doc(&view, cx).update(cx, |doc, cx| doc.drop_changes(cx)),
            }
            cx.run_until_parked();
            assert_eq!(kept_now(data.path(), &key), [], "{end}, and killed at once");
            typed(&view, "a.txt", "again ", cx);
            a_while(cx);
        }
    }

    /// WHEN there is no keystore THEN nothing is written, however long the text is unsaved.
    #[gpui::test]
    fn nothing_typed_is_written_in_the_clear(cx: &mut TestAppContext) {
        let (_root, data, shop, _) = shop("one\n");
        let (view, cx) = started(data.path(), &shop, None, cx);
        typed(&view, "a.txt", "mine ", cx);
        a_while(cx);
        a_while(cx);
        assert!(!FILES.iter().any(|file| data.path().join(file).exists()));
    }

    /// WHEN an older write comes after a newer one THEN the file keeps the newer text.
    #[test]
    fn an_older_write_changes_nothing() {
        let (data, key) = (tempfile::tempdir().unwrap(), Arc::new(SafeStorage::with_random_key()));
        let written = Arc::new(Mutex::new(0));
        let write = |number: u64, text: &str| Write {
            files: vec![data.path().join(FILE)],
            texts: vec![was(At::Sftp { server: None, path: "/a.txt".into() }, text)],
            keystore: Some(key.clone()),
            number,
            written: written.clone(),
        };
        let (old, new) = (write(1, "old"), write(2, "new"));
        new.run().unwrap();
        old.run().unwrap();
        assert_eq!(kept_now(data.path(), &key), [("a.txt".to_owned(), "new".to_owned())]);
    }

    /// A text that is back in its editor stays in the file until it is saved there, dropped, or let
    /// go of with a quit. One run offers it once.
    #[gpui::test]
    fn an_opened_text_stays_kept_until_it_is_settled(cx: &mut TestAppContext) {
        for end in ["saved", "dropped", "quit"] {
            let (_root, data, shop, key) = shop("one\n");
            let kept = data.path().join(FILE);
            let (view, first) = started(data.path(), &shop, Some(&key), cx);
            typed(&view, "a.txt", "mine ", first);
            change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));

            let (view, second) = started(data.path(), &shop, Some(&key), cx);
            answer(&view, "Open", second);
            a_while(second);
            assert!(kept.exists(), "a kill would lose it");
            assert_eq!(offered(&view, second), Vec::<String>::new());

            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            assert_eq!(offered(&view, cx), ["a.txt"], "{end}");
            answer(&view, "Open", cx);
            let doc = doc(&view, cx);
            cx.update(|_, cx| assert_eq!(doc.read(cx).text(cx), "mine one\n"));
            match end {
                "saved" => save(&view, cx),
                "dropped" => doc.update(cx, |doc, cx| doc.drop_changes(cx)),
                _ => change(&view, cx, |ws, _, cx| ws.quit_now(false, cx)),
            }
            cx.run_until_parked();
            assert!(!kept.exists(), "{end}: it would be offered once more");
        }
    }

    /// The first save settles it, and so does another file in its editor: what is typed by the next
    /// look is kept in its place. A new name settles nothing.
    #[gpui::test]
    fn an_opened_text_is_settled_though_more_is_typed(cx: &mut TestAppContext) {
        for end in ["saved", "another file"] {
            let (_root, data, shop, key) = shop("one\n");
            let (kept, folder) = (data.path().join(FILE), Path::new(&shop));
            // Of another length: written in the same tick of the clock, the two are told by that alone.
            std::fs::write(folder.join("b.txt"), "another\n").unwrap();
            let (view, cx) = opened_after(data.path(), &shop, &key, |_| {}, cx);
            let doc = doc(&view, cx);
            doc.update(cx, |doc, cx| doc.type_text("more of ", cx));
            std::fs::rename(folder.join("a.txt"), folder.join("c.txt")).unwrap();
            doc.update(cx, |doc, cx| doc.retarget("c.txt".into(), cx));
            a_while(cx);
            assert!(kept.exists(), "a kill would lose it");
            if end == "saved" {
                save(&view, cx);
                doc.update(cx, |doc, cx| doc.type_text("yet ", cx));
                let on_disk = std::fs::read_to_string(folder.join("c.txt")).unwrap();
                assert_eq!(on_disk, "more of mine one\n");
            } else {
                doc.update(cx, |doc, cx| doc.drop_changes(cx));
                typed(&view, "b.txt", "more ", cx);
            }
            cx.update(|_, cx| assert_eq!(view.read(cx).unsaved_docs(cx).len(), 1));
            a_while(cx);
            let now = kept_now(data.path(), &key);
            let last = match end {
                "saved" => ("c.txt", "more of yet mine one\n"),
                _ => ("b.txt", "more another\n"),
            };
            assert_eq!(now, [(last.0.to_owned(), last.1.to_owned())], "{end}");
        }
    }

    /// Its file is gone, and what is over it gets another name: the text is in the editor alone, so
    /// it stays kept until it is saved there.
    #[gpui::test]
    fn a_text_whose_file_is_gone_stays_kept_under_another_name(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let kept = data.path().join(FILE);
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        let folder = crate::files_panel::folder_key(&shop).unwrap();
        let at = At::File { folder, name: Some("Shop".into()), path: "b.txt".into() };
        leave(&view, vec![was(at, "mine\n")], cx);
        answer(&view, "Open", cx);
        std::fs::create_dir(Path::new(&shop).join("in")).unwrap();
        doc(&view, cx).update(cx, |doc, cx| doc.retarget("in/b.txt".into(), cx));
        a_while(cx);
        assert!(kept.exists(), "a kill would lose it");
        save(&view, cx);
        a_while(cx);
        assert!(!kept.exists(), "it would be offered once more");
    }

    /// Two texts whose files are gone, the second opened right after the first was saved: only the
    /// second stays kept.
    #[gpui::test]
    fn a_saved_text_goes_though_the_next_one_is_opened_at_once(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        let folder = crate::files_panel::folder_key(&shop).unwrap();
        let at = |path: &str| {
            let (folder, path) = (folder.clone(), path.into());
            At::File { folder, name: Some("Shop".into()), path }
        };
        leave(&view, vec![was(at("b.txt"), "first\n"), was(at("c.txt"), "second\n")], cx);
        answer(&view, "Open", cx);
        save(&view, cx);
        assert_eq!(std::fs::read_to_string(Path::new(&shop).join("b.txt")).unwrap(), "first\n");
        answer(&view, "Open", cx);
        a_while(cx);
        cx.update(|_, cx| {
            let kept: Vec<_> = view.read(cx).left.texts.iter().map(|k| &*k.text.text).collect();
            assert_eq!(kept, ["second\n"]);
        });
        assert!(data.path().join(FILE).exists(), "a kill would lose the second");
    }

    /// SFTP can be in a pane and in its window: a text is told from what the other one has unsaved.
    #[test]
    fn a_text_is_found_in_the_editor_it_went_to() {
        let at = |path: &str| At::Sftp { server: None, path: path.into() };
        let (ours, other) = (was(at("w.txt"), "ours"), was(at("p.txt"), "other"));
        // The same text for two servers' files.
        let twin = was(at("p.txt"), "ours");
        for other in [other, twin] {
            for now in [[ours.clone(), other.clone()], [other.clone(), ours.clone()]] {
                assert_eq!(in_its_editor(&ours, &now), Some(&ours));
            }
        }
        let file = At::File { folder: "f".into(), name: None, path: "w.txt".into() };
        assert_eq!(in_its_editor(&ours, &[was(file, "ours")]), None);
    }

    /// The system ends the app again with the text open: the next start offers it as it was then,
    /// and not what it was opened from.
    #[gpui::test]
    fn an_opened_text_is_kept_as_it_is_in_the_end(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let (view, first) = started(data.path(), &shop, Some(&key), cx);
        typed(&view, "a.txt", "mine ", first);
        change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));
        let (view, second) = started(data.path(), &shop, Some(&key), cx);
        answer(&view, "Open", second);
        doc(&view, second).update(second, |doc, cx| doc.type_text("more of ", cx));
        change(&view, second, |ws, _, cx| ws.keep_unsaved(cx));
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["a.txt"]);
        answer(&view, "Open", cx);
        let doc = doc(&view, cx);
        cx.update(|_, cx| assert_eq!(doc.read(cx).text(cx), "more of mine one\n"));
    }

    /// A text that does not open says why, can be copied, and lets the others go first. One on a
    /// server that this device does not have can only be copied.
    #[gpui::test]
    fn a_text_that_does_not_open_blocks_no_other(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let on = |id: &str, path: &str| {
            let server = SshRef::Profile { id: id.into() };
            At::Sftp { server: Some((server, "old-box".into())), path: path.into() }
        };
        let in_files = |folder: &str| At::File {
            folder: folder.into(),
            name: Some("API".into()),
            path: "main.rs".into(),
        };
        let here = At::File {
            folder: crate::files_panel::folder_key(&shop).unwrap(),
            name: Some("Shop".into()),
            path: "a.txt".into(),
        };
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        servers(json!([{"id": "p1", "name": "build-box", "host": "-oNo", "user": "me"}]), cx);
        let api = in_files("ssh:p1:/srv/api");
        let texts = [(on("p7", "/etc/hosts"), "theirs"), (api, "fn main"), (here, "mine\n")];
        leave(&view, texts.map(|(at, text)| was(at, text)).into(), cx);

        assert_eq!(offered(&view, cx), ["hosts (1 of 3)"]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Open"]);
        answer(&view, "Open", cx);
        let no_server = format!("hosts: {}", trunkr_core::projects::NO_SERVER);
        assert_eq!(said(&view, NOT_OPENED, cx), std::slice::from_ref(&no_server));
        assert_eq!(cx.update(|_, cx| view.read(cx).sftp_window()), None, "a window for nothing");
        assert_eq!(offered(&view, cx), ["main.rs (1 of 3)"]);
        answer(&view, "Open", cx);
        let off = "main.rs: Not connected to build-box";
        assert_eq!(said(&view, NOT_OPENED, cx), [&no_server, off]);
        assert_eq!(offered(&view, cx), ["a.txt (1 of 3)"]);
        answer(&view, "Open", cx);
        let doc = doc(&view, cx);
        cx.update(|_, cx| assert_eq!(doc.read(cx).text(cx), "mine\n"));
        save(&view, cx);

        // Their turn again, each with what is left to do.
        let copied = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text())
        };
        assert_eq!(offered(&view, cx), [no_server]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text"]);
        answer(&view, "Copy text", cx);
        assert_eq!(copied(cx).as_deref(), Some("theirs"));
        // Copied, it lets the next one go first, and stays until it is discarded.
        assert_eq!(offered(&view, cx), [off]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text", "Open"]);
        answer(&view, "Copy text", cx);
        assert_eq!(copied(cx).as_deref(), Some("fn main"));
        assert_eq!(offered(&view, cx), ["hosts: copied"]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text"]);
        answer(&view, "Discard", cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert_eq!(offered(&view, cx), ["main.rs: copied"]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text", "Open"]);
        assert!(data.path().join(FILE).exists());
    }

    /// Without a project there is no panel to open a text in: it says so, and can be copied.
    #[gpui::test]
    fn a_text_without_a_project_can_be_copied(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        cx.update(|cx| cx.set_global(TestKeystore(key)));
        let (view, cx) = window_in(data.path(), json!([]), Vec::new(), cx);
        let at = At::File {
            folder: crate::files_panel::folder_key(&shop).unwrap(),
            name: Some("Shop".into()),
            path: "a.txt".into(),
        };
        leave(&view, vec![was(at, "mine\n")], cx);
        answer(&view, "Open", cx);
        assert_eq!(offered(&view, cx), ["a.txt: choose a project first"]);
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text", "Open"]);
        assert!(data.path().join(FILE).exists());
    }

    /// The drive or the folder of a file is not there: nothing says that the file is gone, and the text
    /// opens once it is there again.
    #[gpui::test]
    fn a_file_that_cannot_be_reached_is_not_gone(cx: &mut TestAppContext) {
        let (root, _, shop, key) = shop("one\n");
        let (usual, away) = (Path::new(&shop).join("in"), root.path().join("away"));
        std::fs::create_dir(&usual).unwrap();
        std::fs::write(usual.join("b.txt"), "two\n").unwrap();
        let in_files = At::File {
            folder: crate::files_panel::folder_key(&shop).unwrap(),
            name: Some("Shop".into()),
            path: "in/b.txt".into(),
        };
        let path = usual.join("b.txt").to_string_lossy().into_owned();
        for at in [in_files, At::Sftp { server: None, path }] {
            let data = tempfile::tempdir().unwrap();
            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            let edited = |cx: &mut VisualTestContext| {
                let texts = cx.update(|_, cx| view.read(cx).unsaved_texts(cx));
                texts.iter().any(|text| text.at == at)
            };
            leave(&view, vec![was(at.clone(), "mine\n")], cx);
            std::fs::rename(&usual, &away).unwrap();
            answer(&view, "Open", cx);
            assert_eq!(offered(&view, cx), ["b.txt: cannot be reached"]);
            assert!(!edited(cx));
            std::fs::rename(&away, &usual).unwrap();
            answer(&view, "Open", cx);
            assert_eq!(offered(&view, cx), Vec::<String>::new());
            assert!(edited(cx));
            a_while(cx);
            assert!(data.path().join(FILE).exists(), "a kill would lose it");
        }
    }

    /// A file that is none of ours, or under another key, moves aside at the start, which says so. It
    /// is not written over, nor is an earlier one.
    #[gpui::test]
    fn a_file_that_does_not_read_moves_aside(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let other = SafeStorage::with_random_key().encrypt_string("{}").unwrap();
        let aside = |cx: &mut VisualTestContext, view: &Entity<Workspace>| {
            let line = offered(view, cx).pop().expect("nothing is said");
            let name = line.strip_prefix("Could not be read. The file is now \u{201c}");
            data.path().join(name.and_then(|name| name.strip_suffix('\u{201d}')).expect(&line))
        };
        let mut before = Vec::new();
        for bytes in [other.as_bytes(), b"cut o", &[0xff, 0xfe, 0]] {
            std::fs::write(data.path().join(FILE), bytes).unwrap();
            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            let now = aside(cx, &view);
            assert!(!data.path().join(FILE).exists());
            before.push((now, bytes));
            typed(&view, "a.txt", "mine ", cx);
            change(&view, cx, |ws, _, cx| ws.keep_unsaved(cx));
            assert!(data.path().join(FILE).exists());
            for (file, bytes) in &before {
                assert_eq!(std::fs::read(file).unwrap(), *bytes);
            }
        }
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["a.txt"]);
    }

    /// What `key` seals: "before", typed at the project's b.txt.
    fn sealed_before(shop: &str, key: &SafeStorage) -> String {
        std::fs::write(Path::new(shop).join("b.txt"), "two\n").unwrap();
        let folder = crate::files_panel::folder_key(shop).unwrap();
        let at = At::File { folder, name: None, path: "b.txt".into() };
        key.encrypt_string(&to_json(&[was(at, "before")])).unwrap()
    }

    /// A file that nobody could look into as the app started, its key out of reach or held by another
    /// program: what it has comes back behind the new. Where it still does not read, it stays as it
    /// is, the new goes beside it, and a later start offers both.
    #[gpui::test]
    fn a_file_out_of_reach_is_not_written_over(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let [kept, beside] = FILES.map(|file| data.path().join(file));
        let sealed = sealed_before(&shop, &key);
        std::fs::write(&kept, &sealed).unwrap();
        let (view, first) = started(data.path(), &shop, None, cx);
        assert_eq!(offered(&view, first), Vec::<String>::new());
        typed(&view, "a.txt", "mine ", first);
        first.update(|_, cx| cx.set_global(TestKeystore(key.clone())));
        change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));
        let (view, second) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, second), ["a.txt (1 of 2)"]);

        // A folder there stands for a file that does not open.
        std::fs::remove_file(&kept).unwrap();
        std::fs::create_dir(&kept).unwrap();
        for _ in 0..2 {
            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            // Nothing the first time, what the first run kept the second time.
            assert_eq!(offered(&view, cx).len(), usize::from(beside.exists()));
            typed(&view, "a.txt", "mine ", cx);
            change(&view, cx, |ws, _, cx| ws.keep_unsaved(cx));
            assert!(kept.is_dir() && beside.is_file());
        }
        std::fs::remove_dir(&kept).unwrap();
        std::fs::write(&kept, &sealed).unwrap();
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["a.txt (1 of 2)"]);
        change(&view, cx, |ws, _, cx| ws.write_left(cx));
        assert!(kept.is_file() && !beside.exists(), "both would be offered twice");
    }

    /// Another program holds the file to the end, so that nobody can read it, or nobody replace it:
    /// the new text is kept all the same, and so is the old one.
    #[cfg(windows)]
    #[gpui::test]
    fn a_file_that_another_program_holds_loses_no_text(cx: &mut TestAppContext) {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        for sharing in [0, FILE_SHARE_READ] {
            let (_root, data, shop, key) = shop("one\n");
            let kept = data.path().join(FILE);
            std::fs::write(&kept, sealed_before(&shop, &key)).unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(sharing).open(&kept);
            let held = held.unwrap();
            let (view, first) = started(data.path(), &shop, Some(&key), cx);
            typed(&view, "a.txt", "mine ", first);
            change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));
            drop(held);
            let (view, cx) = started(data.path(), &shop, Some(&key), cx);
            assert_eq!(offered(&view, cx), ["a.txt (1 of 2)"], "shared as {sharing}");
        }
    }

    /// A file whose key was out of reach as the app started turns out at the end to be none of ours:
    /// the next start says so, beside what was kept of that run.
    #[gpui::test]
    fn a_file_that_is_none_of_ours_at_the_end_is_said_at_the_next_start(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let other = SafeStorage::with_random_key().encrypt_string("{}").unwrap();
        std::fs::write(data.path().join(FILE), &other).unwrap();
        let (view, first) = started(data.path(), &shop, None, cx);
        typed(&view, "a.txt", "mine ", first);
        first.update(|_, cx| cx.set_global(TestKeystore(key.clone())));
        change(&view, first, |ws, _, cx| ws.keep_unsaved(cx));
        let aside = format!("{FILE}.bak");
        let line = format!("Could not be read. The file is now \u{201c}{aside}\u{201d}");
        let (view, second) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, second), [&line, "a.txt"]);
        assert_eq!(std::fs::read_to_string(data.path().join(aside)).unwrap(), other);
        // Once.
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        assert_eq!(offered(&view, cx), ["a.txt"]);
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
        answer(&view, "Open", cx);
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
            crate::secret_clipboard::tests::quit(cx);
            assert!(!data.path().join(FILE).exists(), "with a key: {}", key.is_some());
        }
    }

    /// A text stays until it was settled or discarded, over several starts and beside a newer one;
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
        answer(&view, "Open", cx);
        assert_eq!(offered(&view, cx), ["a.txt"]);
        // Its editor has the other text, which is not saved: nothing gives way.
        answer(&view, "Open", cx);
        assert_eq!(offered(&view, cx), ["a.txt: save \u{201c}b.txt\u{201d} first"]);
        let kept = |cx: &mut VisualTestContext| -> Vec<String> {
            cx.update(|_, cx| {
                view.read(cx).left.texts.iter().map(|kept| kept.text.name()).collect()
            })
        };
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx))
        };
        for (keys, left) in [("escape", 1), ("tab enter", 0)] {
            answer(&view, "Discard", cx);
            assert_eq!(asked(cx).as_deref(), Some("Discard unsaved changes?"));
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert_eq!((asked(cx), offered(&view, cx).len()), (None, left), "{keys}");
            assert_eq!(kept(cx), ["b.txt", "a.txt"][..left + 1], "{keys}");
        }
        assert!(data.path().join(FILE).exists());
        save(&view, cx);
        a_while(cx);
        assert!(!data.path().join(FILE).exists());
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
            let server = (SshRef::Profile { id: "p1".into() }, "build-box".to_owned());
            let at = At::Sftp { server: Some(server), path: "/etc/hosts".into() };
            ws.left.texts.push(Kept::new(was(at, "theirs")));
            ws.write_left(cx);
        });

        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        // ssh takes no such host: the connection fails before one is started.
        servers(json!([{"id": "p1", "name": "build-box", "host": "-oNo", "user": "me"}]), cx);
        assert_eq!(offered(&view, cx), ["a.txt (1 of 2)"]);
        answer(&view, "Open", cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_window()).expect("no SFTP window");
        let text = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| sftp.read(cx).unwrap().unsaved_text(cx)).map(|was| was.text)
        };
        assert_eq!(text(cx).as_deref(), Some("mine one\n"));
        assert_eq!(offered(&view, cx), ["hosts"]);
        answer(&view, "Open", cx);
        assert_eq!(offered(&view, cx), ["hosts: save \u{201c}a.txt\u{201d} first"]);
        // The window goes with its text: the server is asked, which does not answer.
        sftp.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        answer(&view, "Open", cx);
        let said = offered(&view, cx);
        assert!(said.len() == 1 && said[0].starts_with("hosts: "), "{said:?}");
        assert!(!said[0].contains("a.txt"), "{said:?}");
        assert_eq!(buttons(&view, cx).0, ["Discard", "Copy text", "Open"]);
        assert!(data.path().join(FILE).exists());
    }

    /// The SFTP window closes over a text that is still on its way there: the message comes back.
    #[gpui::test]
    fn a_text_whose_window_closed_is_offered_again(cx: &mut TestAppContext) {
        let (_root, data, shop, key) = shop("one\n");
        let path = Path::new(&shop).join("a.txt").to_string_lossy().into_owned();
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        leave(&view, vec![was(At::Sftp { server: None, path }, "mine\n")], cx);
        let id = buttons(&view, cx).1;
        change(&view, cx, |ws, window, cx| {
            ws.messages.stack.drop_key(OFFER, trunkr_ui::mono_ms());
            ws.open_left(window, cx);
            ws.sftp_window().unwrap().update(cx, |_, window, _| window.remove_window()).unwrap();
        });
        assert_ne!(buttons(&view, cx).1, id);
        assert_eq!(offered(&view, cx), ["a.txt: it was not opened"]);
        assert_eq!(cx.update(|_, cx| view.read(cx).unsaved_docs(cx)), Vec::<String>::new());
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
        let was =
            was(At::Forward { id: Some("f1".into()), stored: stored.clone() }, &draft.to_string());
        let (view, cx) = started(data.path(), &shop, Some(&key), cx);
        cx.update(|_, cx| crate::config::set_setting(cx, "portForwards", json!([stored])));
        leave(&view, vec![was.clone()], cx);
        assert_eq!(offered(&view, cx), ["Database"]);
        answer(&view, "Open", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.unsaved_docs(cx), ["Database"]);
            assert_eq!(ws.unsaved_forward_text(cx), Some(was.clone()));
        });
        a_while(cx);
        assert!(data.path().join(FILE).exists());
        // Settings asked, and closed.
        change(&view, cx, |ws, _, _| ws.open.settings = None);
        a_while(cx);
        assert!(!data.path().join(FILE).exists());
    }
}
