//! Folders that have another name from now on: Claude Code keeps a project's notes under its folder's
//! name, and the tab Memory goes on where it is, with the note that is open, saved or not.

use std::path::Path;

use gpui::{App, Context};
use trunkr_core::folder_move::Moves;
use trunkr_pulse::carry::folder::Bucket;
use trunkr_pulse::memory::mangle_project_dir;

use super::{MemoryPanel, project_names};
use crate::folder_move::is_kept_under_way;

/// What Claude Code calls a project folder from now on, by what it called it before.
pub(in crate::workspace) struct NewNames(Vec<(String, String)>);

impl NewNames {
    /// The folders of `moves`, and all of theirs that went along.
    pub(in crate::workspace) fn of(moves: &Moves, went: &[Bucket]) -> NewNames {
        let went = went.iter().filter_map(Bucket::names);
        let went = went.map(|(was, now)| (was.to_owned(), now.to_owned()));
        let own = moves.folders();
        let own = own.map(|(was, now)| (mangle_project_dir(&was), mangle_project_dir(&now)));
        NewNames(went.chain(own).collect())
    }

    pub(in crate::workspace) fn now(&self, project: &str) -> Option<&str> {
        let same = |was: &str| match cfg!(windows) {
            true => was.eq_ignore_ascii_case(project),
            false => was == project,
        };
        self.0.iter().find(|(was, _)| same(was)).map(|(_, now)| &**now)
    }

    /// Where the folder of notes `path` is now, if it is one of a project whose folder went along.
    pub(in crate::workspace) fn notes(&self, path: &str) -> Option<String> {
        let notes = Path::new(path);
        let project = notes.parent()?;
        let now = project.with_file_name(self.now(project.file_name()?.to_str()?)?);
        Some(now.join(notes.file_name()?).to_string_lossy().into_owned())
    }
}

impl MemoryPanel {
    /// Whether the notes on screen are on their way to another folder: nothing is read there meanwhile.
    pub(super) fn waits_for_its_name(&self, cx: &App) -> bool {
        self.bucket.as_ref().is_some_and(|bucket| is_kept_under_way(&bucket.project, cx))
    }

    /// The folders have the names `moves` gives them, and Claude Code's notes are where `names` says.
    pub(in crate::workspace) fn move_folders(
        &mut self,
        moves: &Moves,
        names: &NewNames,
        cx: &mut Context<Self>,
    ) {
        let at = self.open.as_mut().map(|open| &mut open.at);
        let declined = self.declined.as_mut().and_then(Option::as_mut);
        let own = [self.bucket.as_mut(), self.pane_bucket.as_mut(), at, declined];
        let listed = self.buckets.iter_mut().map(|bucket| &mut bucket.id);
        for bucket in own.into_iter().flatten().chain(listed) {
            if let Some(now) = names.now(&bucket.project) {
                bucket.project = now.to_owned();
            }
        }
        if let Some(cwd) = &mut self.pane_cwd {
            *cwd = moves.now(cwd);
        }
        self.names = project_names(cx);
        self.sync_key = None;
        // A read of the old folder found it gone.
        self._load = None;
        self.read_anew(cx);
    }

    pub(in crate::workspace) fn read_anew(&mut self, cx: &mut Context<Self>) {
        self.watching = None;
        if self.all.is_some() {
            self.load_all(cx);
        } else {
            self.reload_buckets(cx);
            self.reload(cx);
        }
        self.rewatch(cx);
        cx.notify();
    }
}
