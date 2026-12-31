//! What was written for a commit or a pull request outlasts the app: until it is sent it stands in
//! `git-drafts.json`, which is written with the session, and once more when the app ends. So does what
//! the one button does behind a commit, by repository.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::{App, Context, Entity};
use trunkr_core::folder_move::Moves;
use trunkr_git::drafts::{Commit, Drafts, Pull};
use trunkr_git::notes::{Note, same_checkout};

use super::notes::{Unsaved, give_notes, read, take_notes};
use super::{Draft, GitPanel};
use crate::folder_move::DRAFTS_FILE;

/// The file, and what it was given last.
#[derive(Default)]
pub(super) struct DraftFile {
    /// `None`: there is no data folder, or the file is not to be written over.
    file: Option<PathBuf>,
    text: String,
    given: u64,
    written: Arc<Mutex<u64>>,
}

impl DraftFile {
    /// The file of this data folder and what is in it.
    pub(super) fn open(cx: &App) -> (DraftFile, Drafts) {
        let file = crate::config::data_dir(cx).map(|folder| folder.join(DRAFTS_FILE));
        let drafts = file.as_deref().and_then(|file| read(file, Drafts::parse));
        let file = file.filter(|_| drafts.is_some());
        let drafts = drafts.unwrap_or_default();
        (DraftFile { file, text: drafts.to_json(), ..DraftFile::default() }, drafts)
    }

    /// `text` to be written, unless the file has it.
    fn unsaved(&mut self, text: String) -> Option<Unsaved> {
        let file = self.file.clone()?;
        // A write that failed is tried again; one that runs is waited for.
        let has = *self.written.lock().unwrap_or_else(|e| e.into_inner()) == self.given;
        if has && self.text == text {
            return None;
        }
        self.given += 1;
        self.text.clone_from(&text);
        Some(Unsaved { file, text, number: self.given, written: self.written.clone() })
    }
}

/// The messages of the last run, by their checkouts.
pub(super) fn begun(commits: Vec<Commit>) -> impl Iterator<Item = (String, Draft)> {
    commits.into_iter().map(|commit| {
        let Commit { root, text, amend } = commit;
        (root, Draft { text, amend, filled: None })
    })
}

/// What the user wrote in a checkout: notes, the message of a commit, a pull request.
#[derive(Default)]
pub(crate) struct Written {
    notes: Vec<Note>,
    messages: Vec<(String, Draft)>,
    pulls: Vec<Pull>,
}

impl Written {
    /// The folders of `moves` got other names since it was taken.
    pub(crate) fn move_folders(&mut self, moves: &Moves) {
        let notes = self.notes.iter_mut().map(|note| &mut note.root);
        let messages = self.messages.iter_mut().map(|(root, _)| root);
        let pulls = self.pulls.iter_mut().map(|pull| &mut pull.root);
        notes.chain(messages).chain(pulls).for_each(|root| *root = moves.now(root));
    }
}

/// The checkout `root` is gone, and what was written in it is not for the next one in its folder.
pub(crate) fn take_written(panel: Option<&Entity<GitPanel>>, root: &str, cx: &mut App) -> Written {
    let notes = take_notes(root, cx);
    let Some(panel) = panel else { return Written { notes, ..Written::default() } };
    panel.update(cx, |panel, cx| {
        let messages = panel.drafts.iter().filter(|(key, _)| same_checkout(key, root));
        let messages = messages.map(|(key, draft)| (key.clone(), draft.clone())).collect();
        let mut pulls = panel.pulls.read(cx).written();
        pulls.retain(|pull| same_checkout(&pull.root, root));
        panel.forget_drafts(root, cx);
        Written { notes, messages, pulls }
    })
}

/// The checkout is there again, and what was `written` in it with it.
pub(crate) fn give_written(panel: Option<&Entity<GitPanel>>, written: Written, cx: &mut App) {
    let Written { notes, messages, pulls } = written;
    give_notes(notes, cx);
    let Some(panel) = panel else { return };
    panel.update(cx, |panel, cx| {
        for (root, draft) in messages {
            panel.drafts.entry(root).or_insert(draft);
        }
        panel.pulls.update(cx, |all, _| pulls.into_iter().for_each(|pull| all.go_on(pull)));
    });
}

impl GitPanel {
    /// What the user wrote and did not send, where the file does not have it yet. What the app put in
    /// itself comes by itself again.
    pub(crate) fn unsaved_drafts(&mut self, cx: &App) -> Option<Unsaved> {
        let own =
            |draft: &Draft| !draft.text.is_empty() && draft.filled.as_ref() != Some(&draft.text);
        let commit = |(root, draft): (&String, &Draft)| {
            let Draft { text, amend, .. } = draft.clone();
            own(draft).then(|| Commit { root: root.clone(), text, amend })
        };
        let mut commits: Vec<Commit> = self.drafts.iter().filter_map(commit).collect();
        commits.sort_by(|a, b| a.root.cmp(&b.root));
        let mut pulls = self.pulls.read(cx).written();
        pulls.sort_by(|a, b| (&a.root, &a.branch).cmp(&(&b.root, &b.branch)));
        let mut ways: Vec<_> = self.ways.iter().map(|(at, way)| (at.clone(), *way)).collect();
        ways.sort_by(|a, b| a.0.cmp(&b.0));
        self.draft_file.unsaved(Drafts { commits, pulls, ways }.to_json())
    }

    /// The checkout `root` is gone. Another one may get its folder, and what was written is not for
    /// it.
    pub(crate) fn forget_drafts(&mut self, root: &str, cx: &mut Context<Self>) {
        self.drafts.retain(|key, _| !same_checkout(key, root));
        self.ticks.retain(|key, _| !same_checkout(key, root));
        self.pulls.update(cx, |pulls, _| pulls.forget(root));
    }

    /// Whether a commit message is written for the checkout `root`.
    #[cfg(test)]
    pub(crate) fn has_draft(&self, root: &str) -> bool {
        self.drafts.iter().any(|(key, draft)| same_checkout(key, root) && !draft.text.is_empty())
    }
}
