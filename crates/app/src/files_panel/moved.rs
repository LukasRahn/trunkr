//! Folders that have another name from now on: the tab Files goes on where it is, with the folders that
//! are open in it and the file, saved or not.

use std::path::{Path, PathBuf};

use gpui::{App, Context};
use trunkr_core::folder_move::Moves;

use super::{FilesPanel, PANE_FOLDER, PickedRoots, Root, pane_folder};
use crate::folder_move::is_under_way;

fn now(moves: &Moves, folder: &Path) -> PathBuf {
    moves.now(&folder.to_string_lossy()).into()
}

/// The key `id` of a folder's files, as it is after `moves`.
pub(crate) fn key_now(moves: &Moves, id: &str) -> String {
    match pane_folder(id) {
        Some(folder) => format!("{PANE_FOLDER}{}", now(moves, &folder).display()),
        None => id.to_owned(),
    }
}

impl FilesPanel {
    /// Whether the folder it shows is getting another name now: nothing is read there meanwhile.
    pub(super) fn waits_for_its_name(&self, cx: &App) -> bool {
        matches!(&self.root, Some(Root::Here(root)) if is_under_way(&root.to_string_lossy(), cx))
    }

    /// Whether a file or a folder is made, renamed or deleted here now, in one of the folders of `moves`.
    pub(crate) fn is_at_work_in(&self, moves: &Moves) -> bool {
        let here = |root: &Root| match root {
            Root::Here(root) => moves.to(&root.to_string_lossy()).is_some(),
            Root::There(_) => false,
        };
        self.root.as_ref().is_some_and(here) && self.ops.try_lock().is_err()
    }

    /// The folders have the names `moves` gives them.
    pub(crate) fn move_folders(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let picked = &mut cx.default_global::<PickedRoots>().0;
        *picked = std::mem::take(picked)
            .into_iter()
            .map(|(id, folder)| (key_now(moves, &id), now(moves, &folder)))
            .collect();
        let declined = self.declined.as_mut().and_then(|declined| declined.workspace.as_mut());
        for id in self.workspace.iter_mut().chain(declined) {
            *id = key_now(moves, id);
        }
        let was = self.root.clone();
        for root in self.root.iter_mut().chain(&mut self.home) {
            if let Root::Here(folder) = root {
                *folder = now(moves, folder);
            }
        }
        if self.root != was {
            // What is on its way was read under the old name.
            self.generation += 1;
            self.load_seq += 1;
            (self.loading, self.behind) = (None, None);
            self.drop_colours();
        }
        self.undo.iter_mut().for_each(|undo| undo.move_folders(moves));
        self.doc.update(cx, |doc, cx| doc.move_folders(moves, cx));
        cx.notify();
    }

    /// The folder has its name, or did not get another one: it is read again.
    pub(crate) fn read_anew(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
    }
}
