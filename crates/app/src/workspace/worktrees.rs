//! "Manage worktrees…" in the git badge's menu (Electron's `worktree-dialog.ts`, #743): every
//! worktree of the pane's repository, one row each, with a ✕ on the rows that may go. What may go and what a
//! removal takes along is `manifold_git`'s, decided again from a fresh `git worktree list` on every
//! removal; this only hides the ✕ where git would refuse anyway. Nothing goes without a click and a
//! confirm, and `--force` only after git itself refused for uncommitted changes and the user said
//! yes to losing exactly those.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, Context, ElementId, Entity, ScrollHandle, SharedString, WeakEntity, Window, div,
    prelude::*, px,
};
use manifold_core::chrome::tokens;
use manifold_git::service::{Git, RemoveFailed, Removed};
use manifold_git::worktrees::{Row, removal_confirm_body, row_meta};
use manifold_ui::{
    Choice, ChoiceKind, DialogOptions, IconButton, IconKind, ListRow, Pressed, ScrollArea, Tip,
    chrome, confirm, hsla, open_dialog,
};

use super::Workspace;
use super::git::service;

/// What the dialog says under its title.
const BODY: &str = "Removing one deletes its folder, and its branch once merged.";

/// The folder name, which is what the user recognises: git prints `/` on Windows too, but a path
/// that came any other way may not.
fn folder_name(path: &str) -> &str {
    path.split(['/', '\\']).rfind(|p| !p.is_empty()).unwrap_or(path)
}

/// Every pane in a repository as (pane, root), for git to tell which rows are in use.
type Panes = Vec<(String, String)>;

/// The dialog's list and the line under it.
pub(super) struct WorktreeList {
    workspace: WeakEntity<Workspace>,
    root: String,
    git: Arc<Git>,
    /// `None` until git answered.
    rows: Option<Vec<Row>>,
    /// What each pane in `Panes` is called: "`<pane>` · `<tab>`".
    labels: HashMap<String, String>,
    /// A refusal, or a removal's "Branch kept" (`.prompt-error`).
    note: SharedString,
    scroll: ScrollHandle,
}

impl WorktreeList {
    /// Lists the worktrees anew. `kept` (a removal's "Branch kept") stays in front of a failure:
    /// a failed re-list is said, else the rows would still show a folder that is gone.
    fn list(&mut self, panes: Panes, kept: Option<String>, cx: &mut Context<Self>) {
        let (git, root) = (self.git.clone(), self.root.clone());
        let task = cx.background_executor().spawn(async move {
            let panes: Vec<(&str, &str)> = panes.iter().map(|(p, r)| (&**p, &**r)).collect();
            git.list_worktrees(&root, &panes)
        });
        cx.spawn(async move |this, cx| {
            let listed = task.await;
            let _ = this.update(cx, |list, cx| {
                match listed {
                    Ok(rows) => {
                        list.rows = Some(rows);
                        list.note = kept.unwrap_or_default().into();
                    }
                    Err(e) => {
                        list.rows.get_or_insert_default();
                        list.note = kept.map_or(e.clone(), |k| format!("{k} · {e}")).into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The panes as they are now, and their names; `None` once the window's workspace is gone.
    fn panes(&mut self, cx: &App) -> Option<Panes> {
        let (panes, labels) = self.workspace.upgrade()?.read(cx).panes_in_repos();
        self.labels = labels;
        Some(panes)
    }

    /// A row's ✕: the confirm names the branch and says whether its commits survive.
    fn ask_remove(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Remove \u{201c}{}\u{201d}?", folder_name(&row.entry.path));
        let this = cx.entity().downgrade();
        let path = row.entry.path.clone();
        confirm(window, cx, title, removal_confirm_body(&row), "Remove", "Cancel", {
            move |yes, window, cx| {
                if yes {
                    let _ = this.update(cx, |list, cx| list.remove(path, false, window, cx));
                }
            }
        });
    }

    fn remove(&mut self, path: String, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = self.panes(cx) else { return };
        let (git, root, asked) = (self.git.clone(), self.root.clone(), path.clone());
        let task = cx.background_executor().spawn(async move {
            let panes: Vec<(&str, &str)> = panes.iter().map(|(p, r)| (&**p, &**r)).collect();
            git.remove_worktree(&root, &panes, &asked, force)
        });
        cx.spawn_in(window, async move |this, cx| {
            let removed = task.await;
            // Closed meanwhile: what git did stands, there is just nothing left to show it in.
            let _ = this.update_in(cx, |list, window, cx| {
                list.removed(path, force, removed, window, cx);
            });
        })
        .detach();
    }

    fn removed(
        &mut self,
        path: String,
        force: bool,
        removed: Result<Removed, RemoveFailed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match removed {
            Ok(removed) => {
                let kept =
                    removed.branch_error.map(|e| format!("Folder removed. Branch kept: {e}"));
                if let Some(panes) = self.panes(cx) {
                    self.list(panes, kept, cx);
                }
                if let Some(ws) = self.workspace.upgrade() {
                    ws.update(cx, |ws, cx| ws.refresh_git(cx));
                }
            }
            // git's own "the tree has changes": the second confirm is the user answering for
            // exactly those, and the only way to `--force`.
            Err(failed) if failed.needs_force && !force => {
                let body = format!(
                    "\u{201c}{}\u{201d} has modified or untracked files. Removing it now throws them \
                     away.",
                    folder_name(&path)
                );
                let this = cx.entity().downgrade();
                let title = "Discard uncommitted changes?";
                confirm(window, cx, title, body, "Remove anyway", "Cancel", {
                    move |yes, window, cx| {
                        let _ = this.update(cx, |list, cx| {
                            if yes {
                                list.remove(path, true, window, cx);
                            } else {
                                list.note = failed.error.into();
                                cx.notify();
                            }
                        });
                    }
                });
            }
            Err(failed) => {
                self.note = failed.error.into();
                cx.notify();
            }
        }
    }

    fn row(&self, at: usize, row: &Row, cx: &mut Context<Self>) -> ListRow {
        let pane = row.in_use.iter().find_map(|id| self.labels.get(id)).map(String::as_str);
        let line = ListRow::new(("wt-row", at), folder_name(&row.entry.path).to_owned())
            .name_tip(row.entry.path.clone())
            .meta(row_meta(row, pane))
            .first(at == 0)
            .compact(true);
        // The main checkout and a worktree a pane runs in get no ✕: git refuses both, and an
        // action that can only fail is worse than none.
        if row.main || !row.in_use.is_empty() {
            return line;
        }
        let target = row.clone();
        // Keyed by the folder, not the place in the list: the focus of a removed row's ✕ must
        // not pass on to the row that moves up into its place.
        let id = (ElementId::from("wt-remove"), row.entry.path.clone());
        let remove = IconButton::new(id, IconKind::Nav, "\u{2715}").on_press(cx.listener(
            move |list, _: &Pressed, window, cx| list.ask_remove(target.clone(), window, cx),
        ));
        line.end(Tip::new(("wt-remove-tip", at), "Remove this worktree", remove))
    }
}

impl Render for WorktreeList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let rows: Vec<_> = match &self.rows {
            Some(rows) => rows.iter().enumerate().map(|(at, row)| self.row(at, row, cx)).collect(),
            None => Vec::new(),
        };
        // `.wt-list`: a bordered box of rows, scrolling past 320 px.
        let list = (!rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .max_h(px(320.0))
                .mb(px(10.0))
                .border_1()
                .border_color(hsla(t.border))
                .rounded(manifold_ui::rpx(10.0))
                .overflow_hidden()
                .child(ScrollArea::new("wt-list", &self.scroll).fit().children(rows))
        });
        // `.prompt-error`: one line high even when empty, so the buttons do not jump.
        let note = div()
            .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
            .mb(px(12.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.danger))
            .child(self.note.clone());
        div().flex().flex_col().children(list).child(note)
    }
}

impl Workspace {
    /// Every pane in a repository as (pane, root), and every agent pane as (pane, its folder),
    /// and what the dialog calls each: its name and its tab's (Electron's `paneLabelByPty`).
    pub(super) fn panes_in_repos(&self) -> (Panes, HashMap<String, String>) {
        let mut panes = Vec::new();
        let mut labels = HashMap::new();
        let roots = self.panes.iter().filter_map(|(&id, p)| Some((id, p.git.root()?.to_owned())));
        for (id, folder) in roots.chain(self.agent_folders()) {
            panes.push((id.to_string(), folder));
            labels.insert(id.to_string(), self.worktree_label(id));
        }
        (panes, labels)
    }

    /// A pane's name and its tab's; a torn-off pane's tab is the one it came from.
    pub(super) fn worktree_label(&self, id: manifold_core::layout::PaneId) -> String {
        let name = self.pane_label(id);
        let name = if name.is_empty() { "Pane" } else { name.as_ref() };
        match self.tab_index_of_pane(id) {
            Some(tab) => format!("{name} \u{00b7} {}", self.tabs.title(tab)),
            None => name.to_owned(),
        }
    }

    /// The Worktrees dialog on the repository at `root`.
    pub(super) fn manage_worktrees(
        &mut self,
        root: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (panes, labels) = self.panes_in_repos();
        let (git, workspace) = (service(cx), cx.entity().downgrade());
        let list: Entity<WorktreeList> = cx.new(|cx| {
            let mut list = WorktreeList {
                workspace,
                root,
                git,
                rows: None,
                labels,
                note: SharedString::default(),
                scroll: ScrollHandle::new(),
            };
            list.list(panes, None, cx);
            list
        });
        let mut opts =
            DialogOptions::new("Worktrees", vec![Choice::new("Close", ChoiceKind::Normal, ())]);
        opts.body = Some(BODY.into());
        opts.content = Some(list.into());
        // `.wt-card`.
        opts.width = 520.0;
        open_dialog(window, cx, opts, |_, _, _| {});
    }

    /// The dialog on the active pane's repository without the git menu, for screenshots of it
    /// (`--actions workspace::OpenWorktrees`). Debug builds only.
    #[cfg(debug_assertions)]
    pub(super) fn open_worktrees_here(
        &mut self,
        _: &super::OpenWorktrees,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&self.active) else { return };
        let root = match pane.git.root() {
            Some(root) => root.to_owned(),
            None => pane.cwd.to_string_lossy().into_owned(),
        };
        self.manage_worktrees(root, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::folder_name;

    #[test]
    fn a_row_is_named_by_its_last_folder() {
        assert_eq!(folder_name("C:/code/app.worktrees/mani-falke"), "mani-falke");
        assert_eq!(folder_name(r"C:\code\app\"), "app");
        assert_eq!(folder_name("/repo"), "repo");
        assert_eq!(folder_name("/"), "/");
    }
}
