//! What Ctrl+K and the keys do with the projects: go to one, to a worktree of it or to the next row,
//! and what they start or change in the one the user is in.

use gpui::{Action, Context, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::home::{inside, same_path};
use trunkr_core::projects::{Place, Project};
use trunkr_ui::flash_refused;

use super::WINDOWS;

use crate::workspace::{
    HideProject, NewSavedTab, NewWorktree, NextWorktree, PrevWorktree, RemoveWorktree,
    RenameProject, Workspace,
};

/// Goes to the project saved entry `id` leads, as Home does.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowProject {
    pub id: String,
}

/// Goes to the worktree in `folder` of `project`, as a click on its row does.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowWorktree {
    pub project: String,
    pub folder: String,
}

pub(super) const NO_PROJECT: &str = "Choose a project first";
const NO_WORKTREE: &str = "Choose a worktree first";

impl Workspace {
    pub(in crate::workspace) fn show_project(
        &mut self,
        action: &ShowProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to_project(&action.id, window, cx);
    }

    /// The list Ctrl+K shows is from when it opened: git may have dropped the worktree since.
    pub(in crate::workspace) fn show_worktree(
        &mut self,
        action: &ShowWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = Place::here(&action.project, &action.folder);
        if self.spot_of_place(&place).is_none() {
            return flash_refused(window, cx, "That worktree is gone");
        }
        self.choose(place, window, cx);
    }

    pub(in crate::workspace) fn next_worktree(
        &mut self,
        _: &NextWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_worktree(true, window, cx);
    }

    pub(in crate::workspace) fn prev_worktree(
        &mut self,
        _: &PrevWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_worktree(false, window, cx);
    }

    /// The checkout whose row stands below or above that of the one the user is in, round at the
    /// ends. It opens nothing: past a row whose click opens a saved tab, no shell may start.
    fn step_worktree(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.checkout_rows_listed();
        // In a folded project the user is on its row, whichever checkout they are in.
        let here = self.chosen_spot().and_then(|spot| {
            let same = rows.iter().position(|row| *row == spot);
            same.or_else(|| rows.iter().position(|row| row.0 == spot.0))
        });
        let count = rows.len();
        let to = match (here, down) {
            _ if count == 0 => return flash_refused(window, cx, "No projects yet"),
            (Some(_), _) if count == 1 => return flash_refused(window, cx, "No other worktree"),
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        if let Some(place) = self.place_at(rows[to]) {
            self.go_to_place(place, window, cx);
        }
    }

    /// The project whose folder, or a worktree of which, `folder` is. None on the home folder,
    /// where every entry is a project of its own.
    pub(in crate::workspace) fn project_with(&self, folder: &str) -> Option<&Project> {
        if same_path(folder, &self.projects.home, WINDOWS) {
            return None;
        }
        let there =
            |p: &&Project| p.checkouts.iter().any(|c| same_path(&c.folder, folder, WINDOWS));
        self.projects.built.iter().find(there)
    }

    /// Whether `folder` is in a project of the window. One that holds the home folder tells
    /// nothing: nearly every folder is in it.
    pub(in crate::workspace) fn in_a_project(&self, folder: &str) -> bool {
        let mut roots = self.projects.built.iter().flat_map(|p| &p.checkouts).map(|c| &c.folder);
        let holds = |folder: &str, root: &str| inside(folder, root, WINDOWS);
        roots.any(|root| holds(folder, root) && !holds(&self.projects.home, root))
    }

    /// The id of the project the user is in.
    pub(in crate::workspace) fn chosen_project(&self) -> Option<String> {
        Some(self.projects.built.get(self.chosen_spot()?.0)?.id.clone())
    }

    /// "New worktree…" of the project the user is in.
    pub(in crate::workspace) fn new_worktree_here(
        &mut self,
        _: &NewWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.new_worktree(&id, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    pub(in crate::workspace) fn hide_chosen_project(
        &mut self,
        _: &HideProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.hide_project(&id, true, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    pub(in crate::workspace) fn rename_chosen_project(
        &mut self,
        _: &RenameProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.ask_rename_project(&id, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    /// The worktree the user is in, as its project and its folder. None in the project's own folder
    /// and in the repository's, which stay.
    pub(in crate::workspace) fn chosen_worktree(&self) -> Option<(String, String)> {
        let (at, checkout) = self.chosen_spot().filter(|spot| spot.1 > 0)?;
        let project = self.projects.built.get(at)?;
        let worktree = project.checkouts.get(checkout).filter(|c| !c.main)?;
        self.trusted_root(&project.id)?;
        Some((project.id.clone(), worktree.folder.clone()))
    }

    pub(in crate::workspace) fn remove_chosen_worktree(
        &mut self,
        _: &RemoveWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_worktree() {
            Some((id, folder)) => self.ask_remove_worktree(&id, &folder, window, cx),
            None => flash_refused(window, cx, NO_WORKTREE),
        }
    }

    pub(in crate::workspace) fn new_saved_tab_here(
        &mut self,
        _: &NewSavedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_saved_tab(self.chosen_place(), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::projects::tests::{change, folders, repository, tab, window};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    fn at(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<(usize, usize)> {
        cx.update(|_, cx| view.read(cx).chosen_spot())
    }

    fn step(view: &Entity<Workspace>, down: bool, cx: &mut VisualTestContext) {
        change(view, cx, |ws, window, cx| ws.step_worktree(down, window, cx));
    }

    /// Next and Previous worktree go through the rows as the sidebar has them, round at the ends:
    /// a folded project is one row, a hidden one none while its group is folded. Nothing opens.
    #[gpui::test]
    fn the_keys_step_through_the_rows_of_the_sidebar(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "notes", "old"]);
        repository(&all[..2], true, cx);
        let [shop, _, notes, old] = &all;
        let entry = |id: &str, folder: &str| {
            json!({"id": id, "name": id, "rootCwd": folder, "startCommand": "echo hi",
                "grid": {"rows": 1, "cols": 1}})
        };
        let mut hidden = entry("old", old);
        hidden["hidden"] = json!(true);
        let entries = json!([entry("shop", shop), entry("notes", notes), hidden]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        assert_eq!(at(&view, cx), Some((0, 0)));
        let mut seen = Vec::new();
        for _ in 0..3 {
            step(&view, true, cx);
            seen.push(at(&view, cx));
        }
        assert_eq!(seen, [Some((0, 1)), Some((1, 0)), Some((0, 0))]);
        step(&view, false, cx);
        assert_eq!(at(&view, cx), Some((1, 0)));
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 1, "a saved tab was opened"));

        // From within a folded project, on from its row.
        change(&view, cx, |ws, window, cx| {
            let place = ws.place_at((0, 1)).unwrap();
            ws.go_to_place(place, window, cx);
            ws.fold_project("shop", cx);
            ws.sidebar.hidden_open = true;
        });
        seen.clear();
        for _ in 0..3 {
            step(&view, true, cx);
            seen.push(at(&view, cx));
        }
        assert_eq!(seen, [Some((1, 0)), Some((2, 0)), Some((0, 0))]);
    }

    /// Ctrl+K goes to a worktree by its folder, and says so where git has dropped it since.
    #[gpui::test]
    fn a_picked_worktree_is_the_one_chosen(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, true, cx);
        let [shop, fix] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        let go = |folder: &str| ShowWorktree { project: shop.clone(), folder: folder.to_owned() };
        change(&view, cx, |ws, window, cx| ws.show_worktree(&go("/not/there"), window, cx));
        assert_eq!(at(&view, cx), Some((0, 0)));
        change(&view, cx, |ws, window, cx| ws.show_worktree(&go(fix), window, cx));
        assert_eq!(at(&view, cx), Some((0, 1)));
        change(&view, cx, |ws, window, cx| {
            ws.hide_chosen_project(&HideProject, window, cx);
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.projects.built[0].hidden);
            assert!(ws.on_home(), "no other project is left");
        });
    }

    /// Hiding the project in front goes on to the one beside it; hiding another changes nothing
    /// in front.
    #[gpui::test]
    fn a_hidden_project_gives_way_to_the_one_beside_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["one", "two", "three"]);
        let entry = |folder: &String| {
            json!({"id": folder, "name": folder, "rootCwd": folder,
                "grid": {"rows": 1, "cols": 1}})
        };
        let entries = json!(all.iter().map(entry).collect::<Vec<_>>());
        let (view, cx) = window(entries, vec![tab(1, "1", &all[1], None)], cx);
        let hide = |at: usize, cx: &mut VisualTestContext| {
            let id = all[at].clone();
            change(&view, cx, |ws, window, cx| ws.hide_project(&id, true, window, cx));
        };
        assert_eq!(at(&view, cx), Some((1, 0)));
        hide(0, cx);
        assert_eq!(at(&view, cx), Some((1, 0)));
        hide(1, cx);
        assert_eq!(at(&view, cx), Some((2, 0)));
        cx.update(|_, cx| assert!(view.read(cx).on_empty_place(), "nothing started"));
    }
}
