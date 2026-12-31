//! Folders that have another name from now on: what the tab Git keeps of a checkout by its folder goes
//! along, and what it shows stays as it is.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::path::Path;

use gpui::{App, Context};
use trunkr_core::folder_move::Moves;
use trunkr_git::folder_move::join;
use trunkr_git::refresh::Refresher;
use trunkr_git::service::{Disk, RepoAt};

use super::notes::Unsaved;
use super::{GitPanel, State, notes};
use crate::folder_move::is_under_way;
use crate::workspace::side_panel::GitWhere;

/// `map` with every key as `now` calls it. What stands under such a name already, left from a folder that
/// was there before, is joined to what comes there.
pub(super) fn under<K: Eq + Hash, V>(
    map: &mut HashMap<K, V>,
    now: impl Fn(&K) -> K,
    join: impl Fn(&mut V, V),
) {
    let all = std::mem::take(map).into_iter().map(|(key, value)| (now(&key) != key, key, value));
    let (went, stayed): (Vec<_>, Vec<_>) = all.partition(|(goes, ..)| *goes);
    for (_, key, value) in went.into_iter().chain(stayed) {
        match map.entry(now(&key)) {
            Entry::Occupied(mut there) => join(there.get_mut(), value),
            Entry::Vacant(free) => _ = free.insert(value),
        }
    }
}

impl GitPanel {
    /// Whether git does something for the user in one of the folders of `moves`.
    pub(crate) fn is_at_work_in(&self, moves: &Moves) -> bool {
        self.busy.keys().any(|key| moves.to(key).is_some())
    }

    /// Whether the folder on screen is getting another name now: nothing is read there meanwhile.
    pub(super) fn waits_for_its_name(&self, cx: &App) -> bool {
        matches!(&self.at, GitWhere::Local { path, .. } if is_under_way(&path.to_string_lossy(), cx))
    }

    fn is_in(&self, moves: &Moves) -> bool {
        matches!(&self.at, GitWhere::Local { path, .. }
            if moves.to(&path.to_string_lossy()).is_some())
    }

    /// The folders are about to get other names: what reads in them ends, as it would keep them from it.
    /// [`Self::read_anew`] once that is over.
    pub(crate) fn let_go(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let news = self.news.iter().filter(|(repository, _)| moves.to(repository).is_some());
        news.for_each(|(_, news)| news.watch.cancel());
        if self.is_in(moves) {
            self.drop_reads();
            self.history.update(cx, |history, _| history.let_go());
            self.pulls.update(cx, |pulls, _| pulls.let_go());
        }
    }

    fn drop_reads(&mut self) {
        self.epoch += 1;
        self.watch.cancel();
        self.refresher = Refresher::default();
        (self.writes, self.read_to) = (0, 0);
    }

    pub(crate) fn read_anew(&mut self, cx: &mut Context<Self>) {
        self.follow(cx);
        self.look_again(cx);
        self.history.update(cx, |history, cx| history.look(cx));
        self.pulls.update(cx, |pulls, cx| pulls.hint(cx));
    }

    /// The folders have the names `moves` gives them.
    pub(crate) fn move_folders(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let now = |key: &String| moves.now(key);
        if self.is_in(moves) {
            // What is on its way was read under the old name.
            self.drop_reads();
            self.branches = None;
        }
        if let GitWhere::Local { path, project, .. } = &mut self.at {
            *path = moves.now(&path.to_string_lossy()).into();
            *project = project.take().map(|own| moves.now(&own));
        }
        if let State::Open(open) = &mut self.state {
            open.at = open.at.moved(moves);
        }
        self.kept.values_mut().for_each(|open| open.at = open.at.moved(moves));
        under(&mut self.kept, now, |_, _| {});
        under(&mut self.busy, now, |_, _| {});
        under(&mut self.ticks, now, |_, _| {});
        under(&mut self.ways, now, |_, _| {});
        under(&mut self.news, now, |_, _| {});
        under(&mut self.drafts, now, |draft, left| {
            if left.filled.as_ref() != Some(&left.text) {
                join(&mut draft.text, &left.text);
            }
        });
        self.message_of = self.message_of.as_ref().map(now);
        if let Some(writing) = &mut self.writing {
            writing.key = moves.now(&writing.key);
        }
        self.cleaned = self.cleaned.iter().map(now).collect();
        self.doc.update(cx, |doc, _| {
            if let Some(subject) = &mut doc.subject {
                subject.at = subject.at.moved(moves);
            }
            if let Some(whole) = &mut doc.whole {
                whole.at = whole.at.moved(moves);
            }
        });
        self.history.update(cx, |history, _| history.move_folders(moves));
        self.pulls.update(cx, |pulls, _| pulls.move_folders(moves));
        self.moves.push(moves.clone());
        cx.notify();
    }

    /// The checkout `at`, which a button may have kept from before its folder got another name.
    pub(super) fn as_it_is(&self, at: RepoAt) -> RepoAt {
        // Another folder may have the old name by now, and then that one is meant.
        if self.moves.is_empty() || at.disk != Disk::Here || Path::new(&at.root).is_dir() {
            return at;
        }
        self.moves.iter().fold(at, |at, moves| at.moved(moves))
    }
}

/// The notes on the checkouts in the folders of `moves` are on them under their new names. What is to be
/// written of it, if the list has a file.
pub(crate) fn move_notes(moves: &Moves, cx: &mut App) -> Option<Unsaved> {
    notes::move_roots(moves, cx)
}
