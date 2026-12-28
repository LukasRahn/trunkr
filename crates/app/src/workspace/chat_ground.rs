//! What a chat says under its field: the folder its agent works in, and what git has there. Asked
//! where the workspace's own look at git says something new and when a turn is over, never on a
//! clock of its own.

use gpui::{AppContext as _, Context};
use trunkr_core::layout::PaneId;
use trunkr_git::run::Watch;
use trunkr_git::status::GitStatus;

use super::Workspace;
use crate::chat_pane::{Checkout, Ground};

impl Workspace {
    /// Tells the chat in pane `id` where it is; the lines changed follow once git counted them.
    pub(super) fn tell_ground(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some((chat, pane)) = self.chat_in(id, cx).zip(self.panes.get(&id)) else { return };
        let folder = pane.git.works_in(&pane.cwd).to_path_buf();
        let started = pane.started;
        let checkout = match (pane.git.status(), pane.git.root()) {
            (Some(GitStatus::Repo(repo)), Some(root)) => {
                let head = repo.branch.clone();
                let head = head.unwrap_or_else(|| repo.oid.chars().take(7).collect());
                Some((root.to_owned(), head))
            }
            _ => None,
        };
        let Some((root, branch)) = checkout else {
            return chat.update(cx, |chat, cx| {
                chat.stands_on(Ground { folder, checkout: None }, cx);
            });
        };
        let git = super::git::service(cx);
        let look = cx.background_spawn(async move {
            let at = git.repo_at(&root).ok()?;
            let worktree = at.git_dir != at.common_dir;
            // The workspace's own look counts no changes.
            let watch = Watch::default();
            let changes = git.changes(&at, &watch).ok()?;
            let files = changes.entries.len();
            let counts = git.counts(&at, &changes, &watch).unwrap_or_default();
            let sides = counts.unstaged.values().chain(counts.staged.values());
            let lines = sides.copied().flatten().fold((0, 0), |(a, r), (added, removed)| {
                (a + u64::from(added), r + u64::from(removed))
            });
            Some(Checkout { branch, worktree, files, lines })
        });
        cx.spawn(async move |this, cx| {
            let checkout = look.await;
            let _ = this.update(cx, |ws, cx| {
                // Another program meanwhile, or gone.
                let same = ws.panes.get(&id).is_some_and(|p| p.started == started);
                if same && ws.chat_in(id, cx).as_ref() == Some(&chat) {
                    chat.update(cx, |chat, cx| chat.stands_on(Ground { folder, checkout }, cx));
                }
            });
        })
        .detach();
    }
}
