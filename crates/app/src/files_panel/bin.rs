//! Delete in the Files tab. On this computer what goes, goes to the system's bin at once
//! ([`crate::recycle`]), and Undo brings it back: on the message that says so, or with Ctrl+Z in the
//! tree. What the bin does not take, and everything on a server, is asked about first.

use trunkr_core::folder_move::Moves;
use trunkr_core::workspace_files::entry_path;

use super::*;
use crate::recycle::{self, Gone, NAME, NotBack, Why};

/// So many deletions Ctrl+Z takes back, one after the other.
const UNDOS: usize = 50;

/// What went to the bin from the folder shown then, for Undo.
#[derive(Clone)]
pub(super) struct Undo {
    gone: Gone,
    root: Root,
    path: String,
    /// The file that was open went with it.
    open: Option<String>,
}

impl Undo {
    /// The title and the line of the message with its button.
    fn said(&self) -> (String, String) {
        (format!("Deleted {}", file_name(&self.path)), format!("In the {NAME}"))
    }

    /// The folders have the names `moves` gives them: it comes back into them.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        if let Root::Here(folder) = &mut self.root {
            *folder = moves.path(folder);
        }
        self.gone.move_folders(moves);
    }
}

/// Whether `path` is `of`, or inside it.
fn is_under(path: &str, of: &str) -> bool {
    moved(path, of, "").is_some()
}

impl FilesPanel {
    /// Whether the row `rel` is on its way out.
    pub(super) fn is_going(&self, rel: &str) -> bool {
        self.going
            .iter()
            .any(|(root, going)| Some(root) == self.root.as_ref() && is_under(rel, going))
    }

    /// Deletes the entry `path`, as its kind and its place want it.
    pub(super) fn delete_entry(
        &mut self,
        path: String,
        dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_going(&path) {
            return;
        }
        match &self.root {
            Some(Root::Here(_)) => {}
            _ => return self.ask_delete(path, dir, None, window, cx),
        }
        // What was typed is in no bin: it is asked about as wherever else the file closes.
        match self.unsaved(cx).is_some_and(|open| is_under(&open, &path)) {
            true => self.leave_file(window, cx, move |this, window, cx| {
                this.recycle(path, dir, window, cx)
            }),
            false => self.recycle(path, dir, window, cx),
        }
    }

    fn recycle(&mut self, path: String, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Root::Here(folder) = root.clone() else { return };
        self.problem.clear();
        let going = (root.clone(), path.clone());
        self.going.push(going.clone());
        cx.notify();
        let (ops, at) = (self.ops.clone(), path.clone());
        let task = cx.background_executor().spawn(async move {
            let _one = ops.lock().unwrap_or_else(PoisonError::into_inner);
            match entry_path(&folder, &at) {
                Ok(entry) => recycle::recycle(&entry),
                Err(e) => Err(Why::Failed(e.to_string())),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.going.retain(|one| *one != going);
                cx.notify();
                let here = this.root.as_ref() == Some(&root);
                match done {
                    Ok(gone) => this.went(Undo { gone, root, path, open: None }, window, cx),
                    Err(Why::Gone) if here => {
                        this.close_under(&path, cx);
                        this.changed(cx);
                    }
                    Err(Why::NoBin) if here => {
                        let why = format!("It cannot go to the {NAME}.");
                        this.ask_delete(path, dir, Some(why), window, cx)
                    }
                    Err(Why::Failed(why)) => {
                        let said = format!("{} not deleted: {why}", file_name(&path));
                        match here {
                            true => this.failed(said, cx),
                            false => crate::workspace::say(
                                window,
                                cx,
                                Message::failed("Files", visible_name(&said)),
                            ),
                        }
                    }
                    Err(Why::NoBin) => {
                        let said = format!("{} not deleted", file_name(&path));
                        let why = format!("It cannot go to the {NAME}");
                        crate::workspace::say(window, cx, Message::failed(visible_name(&said), why))
                    }
                    Err(Why::Gone) => {}
                }
            });
        })
        .detach();
    }

    /// It lies in the bin: the panel shows that, and Undo is offered.
    fn went(&mut self, mut undo: Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.as_ref() == Some(&undo.root) {
            let open = self.doc.read(cx).path().map(str::to_owned);
            undo.open = open.filter(|open| is_under(open, &undo.path));
            // Its keys go to the tree, if that shows: it stays then, however little room is left to it by
            // the panes that come up under the file.
            let doc = self.doc.read(cx).focus(cx);
            if undo.open.is_some() && self.shown && doc.contains_focused(window, cx) {
                window.focus(&self.keys.focus.clone(), cx);
            }
            self.close_under(&undo.path, cx);
            self.changed(cx);
        }
        self.may_come_back(undo.clone());
        let this = cx.weak_entity();
        let (title, line) = undo.said();
        let message =
            Message::news(title, line).sign(icons::TRASH).action("Undo", move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.bring_back(undo.clone(), window, cx));
            });
        crate::workspace::say(window, cx, message);
    }

    fn may_come_back(&mut self, undo: Undo) {
        if self.undo.len() == UNDOS {
            self.undo.remove(0);
        }
        self.undo.push(undo);
    }

    /// Ctrl+Z in the tree: the last thing deleted from it comes back, with the next press the one
    /// before.
    pub(super) fn undo_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = |undo: &&Undo| Some(&undo.root) == self.root.as_ref();
        if let Some(undo) = self.undo.iter().rev().find(here).cloned() {
            self.bring_back(undo, window, cx);
        }
    }

    fn bring_back(&mut self, mut undo: Undo, window: &mut Window, cx: &mut Context<Self>) {
        // The message has it as it was then; its folder can have another name since.
        if let Some(at) = self.undo.iter().position(|one| one.gone.is(&undo.gone)) {
            undo = self.undo.remove(at);
        }
        let (ops, gone, root) = (self.ops.clone(), undo.gone.clone(), undo.root.clone());
        let task = cx.background_executor().spawn(async move {
            let _one = ops.lock().unwrap_or_else(PoisonError::into_inner);
            // A project renamed or moved meanwhile would get a second folder under its old name.
            match root {
                Root::Here(folder) if !folder.is_dir() => {
                    Err(NotBack::Failed("the project's folder is not there".into()))
                }
                _ => gone.put_back(),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let name = file_name(&undo.path);
                // One that waits for its name can still come back with the next press.
                let kept = matches!(done, Err(NotBack::Taken | NotBack::Failed(_)));
                match kept {
                    true => this.may_come_back(undo.clone()),
                    // It came back with the key, or never will: its message offers nothing more.
                    false => {
                        let (title, line) = undo.said();
                        crate::workspace::done_elsewhere(cx, title, line);
                    }
                }
                let here = this.root.as_ref() == Some(&undo.root);
                if let Err(why) = done {
                    let title = format!("{name} did not come back");
                    return crate::workspace::say(
                        window,
                        cx,
                        Message::failed(title, why.to_string()),
                    );
                }
                if here {
                    this.keys.mark(undo.path);
                    this.changed(cx);
                    // Nothing the user opened since gives way to it.
                    if let Some(open) = undo.open
                        && !this.doc.read(cx).is_open()
                        && this.loading.is_none()
                    {
                        this.open_file(open, window, cx);
                    }
                    cx.notify();
                }
                // Nobody sees it come back in the tree.
                if !(here && this.shown) {
                    let back = Message::news(format!("{name} is back"), "Where it was");
                    crate::workspace::say(window, cx, back.sign(icons::BRING_BACK).brief());
                }
            });
        })
        .detach();
    }

    /// Deletes for good, once the user says so. `why`: what is in the way of the bin.
    pub(super) fn ask_delete(
        &mut self,
        path: String,
        dir: bool,
        why: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = visible_name(&path);
        let (title, body) = if dir {
            let body = format!("“{shown}” and everything inside it will be permanently deleted.");
            ("Delete folder?", body)
        } else {
            ("Delete file?", format!("“{shown}” will be permanently deleted."))
        };
        let body = why.map(|why| format!("{why} {body}")).unwrap_or(body);
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        confirm(window, cx, title, body, "Delete", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| this.remove(path, asked, window, cx));
            }
        });
    }

    pub(super) fn remove(
        &mut self,
        path: String,
        asked: Option<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = path.clone();
        let op = move |files: &Files| files.delete(&at);
        self.run(asked, window, cx, op, move |this, _, cx| {
            // An open file was it, or inside it.
            this.close_under(&path, cx);
            this.changed(cx);
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::tests::{hosted, keys_to, settle, some, stands};
    use super::*;

    fn a_bin() -> tempfile::TempDir {
        let bin = tempfile::tempdir().unwrap();
        recycle::TEST_BIN.set(Some(bin.path().to_owned()));
        bin
    }

    /// WHEN the open file is deleted with the key, THEN it goes to the bin with no question and
    /// closes, and Ctrl+Z in the tree brings both back.
    #[gpui::test]
    fn a_deleted_file_comes_back(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, dirs) = hosted(cx);
        let file = dirs[0].path().join("a.txt");
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| {
            let tree = panel.read(cx).keys.focus.clone();
            window.focus(&tree, cx);
        });
        settle(cx);
        let mac = cfg!(target_os = "macos");
        cx.simulate_keystrokes(if mac { "cmd-backspace" } else { "delete" });
        settle(cx);
        assert!(!file.exists());
        assert_eq!(stands(&host, cx), (some("Alpha"), None, 0));
        assert!(panel.read_with(cx, |p, _| p.going.is_empty()));
        cx.simulate_keystrokes(if mac { "cmd-z" } else { "ctrl-z" });
        settle(cx);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\n");
        assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 0));
    }

    /// WHEN two files were deleted, THEN Ctrl+Z brings back the last one, and once more the first.
    #[gpui::test]
    fn one_after_the_other_comes_back(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, dirs) = hosted(cx);
        fs::write(dirs[0].path().join("b.txt"), "two").unwrap();
        let there = |name: &str| dirs[0].path().join(name).exists();
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        for name in ["a.txt", "b.txt"] {
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.delete_entry(name.into(), false, window, cx))
            });
            settle(cx);
            assert!(!there(name));
        }
        let undo = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| panel.update(cx, |p, cx| p.undo_last(window, cx)));
            settle(cx);
        };
        undo(cx);
        assert!(there("b.txt") && !there("a.txt"));
        undo(cx);
        assert!(there("a.txt"));
        undo(cx);
        assert!(panel.read_with(cx, |p, _| p.undo.is_empty()));
    }

    /// WHEN the project's folder has another name by now, THEN Undo makes no second one.
    #[gpui::test]
    fn undo_makes_no_folder_of_the_old_name(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, _dirs) = hosted(cx);
        let old = tempfile::tempdir().unwrap();
        let root = old.path().join("shop");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "one").unwrap();
        let gone = recycle::recycle(&root.join("a.txt")).unwrap();
        let undo = Undo { gone, root: Root::Here(root.clone()), path: "a.txt".into(), open: None };
        fs::rename(&root, old.path().join("store")).unwrap();
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let bring = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.bring_back(undo.clone(), window, cx));
            });
            settle(cx);
        };
        bring(cx);
        assert!(!root.exists());
        // Under its name again, the file comes back.
        fs::rename(old.path().join("store"), &root).unwrap();
        bring(cx);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one");
    }

    /// WHEN the project's folder got another name since in the app, THEN what was deleted from it comes
    /// back into it: with the key, and with the button of the message that said it was deleted.
    #[gpui::test]
    fn what_was_deleted_comes_back_into_the_renamed_folder(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, _dirs) = hosted(cx);
        let at = tempfile::tempdir().unwrap();
        let (was, now) = (at.path().join("shop"), at.path().join("store"));
        fs::create_dir(&was).unwrap();
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        for name in ["a.txt", "b.txt"] {
            fs::write(was.join(name), name).unwrap();
            let gone = recycle::recycle(&was.join(name)).unwrap();
            let root = Root::Here(was.clone());
            let undo = Undo { gone, root, path: name.into(), open: None };
            panel.update(cx, |p, _| p.may_come_back(undo));
        }
        let of_message = panel.read_with(cx, |p, _| p.undo[0].clone());
        fs::rename(&was, &now).unwrap();
        let moves = Moves::rename(&was.to_string_lossy(), "store", true, cfg!(windows));
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.move_folders(&moves, cx);
                p.root = Some(Root::Here(now.clone()));
                p.undo_last(window, cx)
            })
        });
        settle(cx);
        assert!(now.join("b.txt").exists() && !now.join("a.txt").exists());
        cx.update(|window, cx| panel.update(cx, |p, cx| p.bring_back(of_message, window, cx)));
        settle(cx);
        assert!(now.join("a.txt").exists() && !was.exists());
        assert!(panel.read_with(cx, |p, _| p.undo.is_empty()));
    }

    /// WHEN a file is deleted while the keys are in it and the tree shows, THEN they go to the tree, which
    /// is where the next one is deleted and this one comes back.
    #[gpui::test]
    fn the_keys_go_from_a_deleted_file_to_the_tree(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, _dirs) = hosted(cx);
        keys_to(&host, true, cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.delete_entry("a.txt".into(), false, window, cx))
        });
        settle(cx);
        assert_eq!(stands(&host, cx), (some("Alpha"), None, 0));
        assert!(cx.update(|window, cx| panel.read(cx).keys.focus.is_focused(window)));
    }

    /// WHEN the open file has unsaved text, THEN deleting it asks about that first.
    #[gpui::test]
    fn unsaved_text_is_asked_about(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let delete = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.delete_entry("a.txt".into(), false, window, cx))
            });
            settle(cx);
        };
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        delete(cx);
        assert_eq!(stands(&host, cx).2, 1);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(dirs[0].path().join("a.txt").exists());
        assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 0));
    }

    /// WHEN there is no bin for it, THEN nothing goes until the user says so.
    #[gpui::test]
    fn without_a_bin_it_asks(cx: &mut gpui::TestAppContext) {
        recycle::TEST_BIN.set(None);
        let (host, cx, dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.delete_entry("a.txt".into(), false, window, cx))
        });
        settle(cx);
        assert!(dirs[0].path().join("a.txt").exists());
        assert_eq!(stands(&host, cx).2, 1);
    }

    /// WHEN a file on a server is deleted, THEN nothing goes until the user says so: it has no bin.
    #[gpui::test]
    fn on_a_server_it_asks(cx: &mut gpui::TestAppContext) {
        let _bin = a_bin();
        let (host, cx, _dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let place = ServerPlace::new("server", "/srv/shop").unwrap();
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.root = Some(Root::There(place));
                p.delete_entry("a.txt".into(), false, window, cx);
            })
        });
        settle(cx);
        assert!(panel.read_with(cx, |p, _| p.going.is_empty() && p.undo.is_empty()));
        assert_eq!(stands(&host, cx).2, 1);
    }
}
