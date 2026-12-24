//! The layout in use (#940): the built-in default, or a layout file of `layouts/`
//! ([`crate::layout_files`]) this device picked (`settings.layoutFile`) in the header's menu,
//! Settings, by the key or in the picker. The window follows that file as it changes on disk,
//! keeps the last good version of a refused one and says why, and shows the default while it is
//! gone; the way back (`apply.rs`) returns the default.

use std::rc::Rc;

use gpui::{Action, App, Context, Window, actions};
use manifold_core::theme_file::Problem;
use manifold_core::window_layout::{Layout, default_layout, parse};
use manifold_ui::{MenuFamily, MenuItem, open_dropdown, toast, toast_refused};
use schemars::JsonSchema;
use serde::Deserialize;

use super::Workspace;
use crate::config::AppConfig;
use crate::layout_files::{self, LayoutFiles};
use crate::shipped::{Kind, is_shipped};
use crate::theme_history as history;
use manifold_core::clock::epoch_now_ms;
use manifold_core::theme_history::Entry;
use manifold_core::workspaces;

actions!(workspace, [NextLayout, LayoutsMenu]);

/// Shows a layout and keeps it in use on this device: a layout file's id, `""` the default
/// (`--actions`, the picker, the header's menu).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SetLayout {
    pub id: String,
}

/// A copy that is the user's (#1024): the layout that shows (`mod_id` `""`), or the mod
/// `mod_id` (the picker, `--actions`).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct Duplicate {
    pub mod_id: String,
}

/// What the picker offers to duplicate: the name of the layout in use, and each mod by id and
/// name.
pub fn duplicate_choices(cx: &App) -> (String, Vec<(String, String)>) {
    let in_use = layout_files::in_use(cx);
    let good =
        |id: &String| cx.try_global::<LayoutFiles>()?.look.good.get(id).map(|l| l.name.clone());
    let layout = in_use.as_ref().and_then(good).unwrap_or_else(|| "Default".to_owned());
    let mods = crate::mods::list(cx).into_iter().map(|m| (m.id, m.name)).collect();
    (layout, mods)
}

/// What the menus, Settings, the key and the picker offer: the default, then each layout file
/// read good, by name.
pub(crate) fn choices(cx: &App) -> Vec<(Option<String>, String)> {
    let good = cx.try_global::<LayoutFiles>().map(|f| &f.look.good);
    let mut files: Vec<(String, String)> =
        good.into_iter().flatten().map(|(id, l)| (l.name.clone(), id.clone())).collect();
    files.sort();
    let files = files.into_iter().map(|(name, id)| (Some(id), name));
    std::iter::once((None, "Default".to_owned())).chain(files).collect()
}

/// The layout to open the window in: the file in use when it was read good, else the default.
pub(super) fn at_start(cx: &App) -> (Option<String>, Layout) {
    let good = |id: &String| cx.try_global::<LayoutFiles>()?.look.good.get(id).cloned();
    match layout_files::in_use(cx).and_then(|id| Some((good(&id)?, id))) {
        Some((layout, id)) => (Some(id), layout),
        None => (None, default_layout()),
    }
}

/// The title of what the start tells about the layouts and mods.
const START_TITLE: &str = "Layouts and mods";

/// The one line for the layout file `id` that cannot show: what is wrong with it (by its last
/// good name), or that it is not there.
fn not_shown(id: &str, cx: &App) -> String {
    let files = cx.try_global::<LayoutFiles>();
    let name = files.and_then(|f| f.look.good.get(id)).map_or(id, |l| l.name.as_str());
    match files.and_then(|f| f.look.problems.get(id)) {
        Some((Err(problem), _)) => format!("{name}: {problem}"),
        _ => format!("Layout \"{id}\" not found"),
    }
}

/// The header's and Settings' Open folder: the layouts folder in the system's file manager, with
/// its guide.
pub(crate) fn open_folder(window: &mut Window, cx: &mut App) {
    let Some(dir) = layout_files::folder(cx) else {
        return toast_refused(window, cx, "No data folder");
    };
    match layout_files::ensure(&dir) {
        Ok(()) => cx.open_with_system(&dir),
        Err(e) => toast_refused(window, cx, format!("Layouts folder: {e}")),
    }
}

impl Workspace {
    /// Shows the layout `id` (`None`: the default) as the folder last read it good; saves nothing.
    /// `false`: no such file read good, and nothing changed.
    pub(super) fn show_layout(&mut self, id: Option<String>, cx: &mut Context<Self>) -> bool {
        let layout = match &id {
            None => default_layout(),
            Some(id) => {
                let files = cx.try_global::<LayoutFiles>();
                let Some(layout) = files.and_then(|f| f.look.good.get(id)) else { return false };
                layout.clone()
            }
        };
        // The file's own sizes again: a divider's drag holds until the file that took it shows.
        if let Some(id) = &id {
            self.forget_dragged_sizes(id);
            self.forget_dropped_floats(id);
        }
        // Arrange works on the one layout file it was turned on in.
        if self.layout_id != id {
            self.end_arrange(cx);
        }
        // A divider's drag begun on what showed before (another saved the file meanwhile) ends:
        // its node may be another one now.
        if *self.layout != layout && matches!(self.drags.divider, Some(super::Drag::Node { .. })) {
            self.drags.divider = None;
        }
        self.layout = Rc::new(layout);
        self.layout_id = id;
        self.file_to_editor();
        cx.notify();
        true
    }

    /// The app's own change of the layout file shown (#940: a divider's drag, a toggle), made
    /// by `edit` (the file's id, its text) to the text as it is on disk now, so another's save
    /// since the last look stays. `false`: no layout file shows, or nothing was written, and
    /// one short line says why. A text that reads as another layout than the one shown is one
    /// such: the user acted on what shows, and the change would land on another node or item
    /// there. A look then shows that version at once.
    pub(super) fn edit_layout(
        &mut self,
        edit: impl FnOnce(&str, &str) -> Result<String, Problem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut id) = self.layout_id.clone() else { return false };
        // #1024: Manifold's own layout stays as shipped; the change goes into a copy of it.
        if is_shipped(Kind::Layouts, &id) {
            match self.own_copy(window, cx) {
                Some(copy) => id = copy,
                None => return false,
            }
        }
        let shown = self.layout.clone();
        let mut stale = false;
        let checked = |text: &str| {
            // A text that does not read at all is `edit`'s to refuse, with what is wrong.
            stale = parse(&id, text).layout.is_ok_and(|now| now != *shown);
            if stale {
                return Err(Problem("changed on disk, try again".into()));
            }
            edit(&id, text)
        };
        match layout_files::edit(&id, checked, cx) {
            Ok(()) => true,
            Err(why) => {
                if stale {
                    layout_files::look_now(cx);
                }
                toast_refused(window, cx, format!("{} not saved: {why}", self.layout.name));
                false
            }
        }
    }

    /// The user's pick: the layout `id` (`None`: the default) shows, and stays in use on this
    /// device. `false`: no such file read good, and nothing changed or was saved.
    pub(super) fn pick_layout(&mut self, id: Option<String>, cx: &mut Context<Self>) -> bool {
        let shown = self.show_layout(id.clone(), cx);
        if shown {
            layout_files::set_in_use(cx, id.as_deref());
            (self.layout_want, self.layout_back) = (id, false);
        }
        shown
    }

    /// [`pick_layout`](Self::pick_layout), and a file that cannot show says why.
    pub(super) fn use_layout(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pick_layout(id.clone(), cx) {
            let line = not_shown(id.as_deref().unwrap_or_default(), cx);
            toast_refused(window, cx, line);
        }
    }

    /// Duplicate (#1024): a copy of the layout that shows, or of a mod, that is the user's.
    pub(super) fn duplicate(
        &mut self,
        action: &Duplicate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.mod_id.is_empty() {
            self.duplicate_layout(window, cx);
            return;
        }
        let Some(dir) = crate::mods::folder(cx) else {
            return toast_refused(window, cx, "No data folder");
        };
        match crate::mods::duplicate(cx, &dir, &action.mod_id) {
            Ok(id) => toast(window, cx, format!("Mod copied as {id}")),
            Err(why) => toast_refused(window, cx, format!("Not copied: {why}")),
        }
    }

    /// The layout that shows, copied as the user's own (the shipped mods it names copied with
    /// it), and shown in its place. Its id; `None` when nothing was copied, and a line says why.
    pub(super) fn duplicate_layout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let Some(dir) = layout_files::folder(cx) else {
            toast_refused(window, cx, "No data folder");
            return None;
        };
        let mods = crate::mods::folder(cx);
        let shown = self.layout_id.as_deref();
        let copied = crate::mods::duplicate_layout(cx, &dir, mods.as_deref(), shown);
        let id = match copied {
            Ok(id) => id,
            Err(why) => {
                toast_refused(window, cx, format!("Not copied: {why}"));
                return None;
            }
        };
        layout_files::look_now(cx);
        let shown = self.show_own(&id, window, cx)?;
        toast(window, cx, format!("Layout: {}", self.layout.name));
        Some(shown)
    }

    /// The user's own copy of the shipped layout that shows (#1024), for a change to go into:
    /// one made before (its `from` names the shipped one), else a new one; shown in its place.
    pub(super) fn own_copy(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let from = self.layout_id.clone()?;
        let dir = layout_files::folder(cx)?;
        let made = cx
            .try_global::<LayoutFiles>()
            .and_then(|files| crate::shipped::copy_of(&dir, files.look.good.keys(), &from));
        match made {
            Some(id) => self.show_own(&id, window, cx),
            None => self.duplicate_layout(window, cx),
        }
    }

    /// Shows the user's layout `id` where the one showing was chosen: as this tab's saved
    /// workspace's layout when that named it, else as the layout in use. `None`, and a line why,
    /// when it cannot show.
    fn show_own(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let shown = self.layout_id.clone();
        let tab = self.tab_layout(cx).filter(|(_, file)| shown.as_ref() == Some(file));
        let ok = match tab {
            Some((workspace, _)) if self.layout_good(id, cx) => {
                self.set_workspace_layout(&workspace, Some(id.to_owned()), window, cx)
                    && self.layout_id.as_deref() == Some(id)
            }
            _ => self.pick_layout(Some(id.to_owned()), cx),
        };
        if !ok {
            let line = not_shown(id, cx);
            toast_refused(window, cx, line);
            return None;
        }
        Some(id.to_owned())
    }

    pub(super) fn set_layout(
        &mut self,
        action: &SetLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = Some(action.id.clone()).filter(|id| !id.is_empty());
        self.use_layout(id, window, cx);
    }

    /// The key: the next of the default and the files, the default after the last; its name in a
    /// toast, as nothing else says which came.
    pub(super) fn next_layout(
        &mut self,
        _: &NextLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices = choices(cx);
        let at = choices.iter().position(|(id, _)| *id == self.layout_id);
        let (id, name) = choices[at.map_or(0, |i| (i + 1) % choices.len())].clone();
        self.use_layout(id, window, cx);
        toast(window, cx, format!("Layout: {name}"));
    }

    /// The active tab's saved workspace and the layout file it asks for, if it asks for one.
    /// None after the way back, until a layout is picked again.
    fn tab_layout(&self, cx: &App) -> Option<(String, String)> {
        if self.layout_back {
            return None;
        }
        let id = self.tabs.tab(self.tabs.active_index())?.workspace_id.clone()?;
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let file = workspaces::layout_of(workspaces::find(config, &id)?)?.to_owned();
        Some((id, file))
    }

    /// #940: a tab of another than the last shows its saved workspace's layout, or the layout in
    /// use; so a pick from the menu holds until the next switch of tabs. A workspace's file this
    /// device cannot show leaves the layout in use, and says why the first time this run.
    pub(super) fn follow_tab_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.tabs.tab_key(self.tabs.active_index());
        if key == self.layout_tab {
            return;
        }
        // Asked from a torn-off pane's window: the main window takes it, and any line.
        if window.window_handle() != self.main_window {
            let ws = cx.weak_entity();
            let _ = self.main_window.update(cx, move |_, window, cx| {
                window.defer(cx, move |window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.follow_tab_layout(window, cx));
                });
            });
            return;
        }
        self.layout_tab = key;
        let in_use = layout_files::in_use(cx);
        let tab = self.tab_layout(cx);
        self.layout_want = tab.as_ref().map(|(_, file)| file.clone()).or(in_use.clone());
        let want = match tab {
            Some((_, file)) if self.layout_good(&file, cx) => Some(file),
            Some((workspace, file)) => {
                if self.layout_told.insert(workspace) {
                    let files = cx.try_global::<LayoutFiles>();
                    let broken = files.is_some_and(|f| f.look.problems.contains_key(&file));
                    let line = if broken {
                        not_shown(&file, cx)
                    } else {
                        format!("Layout \"{file}\" is not on this device")
                    };
                    toast_refused(window, cx, line);
                }
                in_use
            }
            None => in_use,
        };
        if want != self.layout_id && !self.show_layout(want, cx) {
            self.show_layout(None, cx);
        }
    }

    fn layout_good(&self, id: &str, cx: &App) -> bool {
        cx.try_global::<LayoutFiles>().is_some_and(|f| f.look.good.contains_key(id))
    }

    /// A saved workspace's layout set from its menu (#940): `None` for the layout in use. Its tab,
    /// active now, shows it at once. `false`: no such workspace.
    pub(super) fn set_workspace_layout(
        &mut self,
        workspace: &str,
        layout: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut gone = false;
        crate::config::update(cx, |c| {
            workspaces::set_layout(c, workspace, layout.as_deref()).unwrap_or_else(|_| {
                gone = true;
                c.clone()
            })
        });
        if gone {
            toast_refused(window, cx, super::home::GONE);
            return false;
        }
        self.layout_told.remove(workspace);
        self.layout_back = false;
        // Its tab, active now, takes it at once; another tab's pick holds.
        let active = self.tabs.tab(self.tabs.active_index());
        if active.and_then(|t| t.workspace_id.as_deref()) == Some(workspace) {
            self.layout_tab = None;
            self.follow_tab_layout(window, cx);
        }
        true
    }

    /// "Layout" in a saved workspace's menu (#940): the layout in use, or a file of its own; none
    /// while there is no layout file. A file this device lacks stays listed while it is chosen.
    pub(super) fn workspace_layout_row(
        &self,
        config: &serde_json::Map<String, serde_json::Value>,
        id: &str,
        cx: &Context<Self>,
    ) -> Option<MenuItem> {
        let chosen =
            workspaces::find(config, id).and_then(workspaces::layout_of).map(str::to_owned);
        let mut files: Vec<(Option<String>, String)> =
            choices(cx).into_iter().filter(|(file, _)| file.is_some()).collect();
        if files.is_empty() && chosen.is_none() {
            return None;
        }
        if let Some(missing) =
            chosen.clone().filter(|c| !files.iter().any(|(f, _)| f.as_ref() == Some(c)))
        {
            files.push((Some(missing.clone()), missing));
        }
        let this = cx.weak_entity();
        let rows =
            std::iter::once((None, "Layout in use".to_owned())).chain(files).map(|(file, name)| {
                let (this, id, current) = (this.clone(), id.to_owned(), file == chosen);
                MenuItem::item(name, move |window, cx| {
                    let file = file.clone();
                    let _ =
                        this.update(cx, |ws, cx| ws.set_workspace_layout(&id, file, window, cx));
                })
                .current(current)
            });
        Some(MenuItem::submenu("Layout", rows.collect()))
    }

    /// #940: the layout file the window wants, or else the one it shows, as the layouts folder has
    /// it after a look. A good new version shows; a refused one keeps what shows and says why,
    /// once per look that read it; a gone one leaves the layout in use for a workspace's own (the
    /// default for the one in use), the setting kept, so the layout comes back with the file.
    pub(super) fn follow_layout_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = cx.try_global::<LayoutFiles>() else { return };
        let want = self.layout_want.clone();
        let mut ids = [want.clone(), self.layout_id.clone()].into_iter().flatten();
        let Some(id) = ids.find(|id| files.changed.contains(id)) else { return };
        let good = files.look.problems.get(&id).map(|(read, _)| read.is_ok());
        let line = not_shown(&id, cx);
        match good {
            Some(true) => {
                self.show_layout(Some(id), cx);
            }
            Some(false) => toast_refused(window, cx, line),
            None => {
                let own = want.as_ref() == Some(&id);
                let in_use = layout_files::in_use(cx).filter(|f| own && *f != id);
                if !in_use.is_some_and(|f| self.show_layout(Some(f), cx)) {
                    self.show_layout(None, cx);
                }
                toast_refused(window, cx, line);
            }
        }
    }

    /// The start: a layout file in use that did not open the window says why, once; the first
    /// tab's saved workspace may have a layout of its own.
    pub(super) fn layout_at_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Notices that stay until closed (#1182): at the start the window may not be looked at,
        // and each line keeps its own (#1180). #1024: a shipped layout or mod someone edited,
        // kept aside by the start.
        for line in crate::shipped::take_notices(cx) {
            self.good_notice(START_TITLE, line, cx);
        }
        if let Some(id) = layout_files::in_use(cx)
            && self.layout_id.as_deref() != Some(id.as_str())
        {
            self.notice(START_TITLE, not_shown(&id, cx), cx);
        }
        self.follow_tab_layout(window, cx);
    }

    /// The header's Layouts button: its menu under it (at the pointer from a key).
    pub(super) fn layouts_menu(
        &mut self,
        _: &LayoutsMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.layouts_menu_items(cx);
        open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
    }

    /// Open folder, Duplicate, History and Arrange, then the layouts with ✓ on the one showing.
    fn layouts_menu_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let ws = cx.entity().downgrade();
        // The actions first (#1188): a long list of layouts would scroll them out of view.
        let mut items = vec![MenuItem::item("Open folder", open_folder)];
        let copy = ws.clone();
        let duplicate = move |window: &mut Window, cx: &mut App| {
            let _ = copy.update(cx, |ws, cx| ws.duplicate_layout(window, cx));
        };
        items.push(MenuItem::item("Duplicate", duplicate));
        let history = self.history_items(cx);
        if !history.is_empty() {
            items.push(MenuItem::submenu("History", history));
        }
        let deleted = deleted_items(cx);
        if !deleted.is_empty() {
            items.push(MenuItem::submenu("Deleted", deleted));
        }
        let list = ws.clone();
        let arrange = move |window: &mut Window, cx: &mut App| {
            let _ = ws.update(cx, |ws, cx| ws.toggle_arrange(&super::arrange::Arrange, window, cx));
        };
        items.push(MenuItem::item("Arrange", arrange).current(self.arranging()));
        items.push(MenuItem::Separator);
        items.push(MenuItem::Caption("Layouts".into()));
        for (id, name) in choices(cx) {
            let current = id == self.layout_id;
            let ws = list.clone();
            let pick = move |window: &mut Window, cx: &mut App| {
                let _ = ws.update(cx, |ws, cx| ws.use_layout(id.clone(), window, cx));
            };
            items.push(MenuItem::item(name, pick).current(current));
        }
        items
    }

    /// The earlier versions of the layout file that shows (#1024), newest first and the newest
    /// checked; a click brings one back. Empty for the default, a shipped layout, or a file with
    /// one version.
    fn history_items(&self, cx: &App) -> Vec<MenuItem> {
        // The file in use that does not read shows the default, and its good versions stay
        // within reach (#1178): then its newest one is worth bringing back too.
        let broken = self.layout_id.is_none();
        let id = self.layout_id.clone().or_else(|| layout_files::in_use(cx));
        let Some(id) = id.filter(|id| !is_shipped(Kind::Layouts, id)) else {
            return Vec::new();
        };
        let Some(dir) = layout_files::folder(cx) else { return Vec::new() };
        let Some(root) = history::root(&dir) else { return Vec::new() };
        let versions: Vec<Entry> =
            history::entries(&root, &id).into_iter().rev().filter(|e| e.is_version()).collect();
        if versions.len() < if broken { 1 } else { 2 } {
            return Vec::new();
        }
        let now = chrono::Local::now();
        let ats: Vec<u64> = versions.iter().map(|e| e.at).collect();
        let labels = history::labels(&ats, &now);
        let rows = versions.into_iter().zip(labels).enumerate().map(|(i, (e, label))| {
            let (id, dir, root) = (id.clone(), dir.clone(), root.clone());
            let restore = move |window: &mut Window, cx: &mut App| match history::restore(
                &root,
                &dir,
                &id,
                e,
                epoch_now_ms(),
            ) {
                Ok(()) => layout_files::look_now(cx),
                Err(err) => toast_refused(window, cx, format!("Restore failed: {err}")),
            };
            MenuItem::item(label, restore).current(i == 0 && !broken)
        });
        rows.collect()
    }
}

/// One row per deleted layout file, by its id, with when it went; a click brings its newest
/// version back (#1178).
fn deleted_items(cx: &App) -> Vec<MenuItem> {
    let Some(dir) = layout_files::folder(cx) else { return Vec::new() };
    let Some(root) = history::root(&dir) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let present: std::collections::BTreeSet<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .collect();
    let now = chrono::Local::now();
    let rows = history::deleted(&root, &present).into_iter().map(|gone| {
        let (dir, root, label) = (dir.clone(), root.clone(), history::label(gone.deleted_at, &now));
        let (id, version) = (gone.id.clone(), gone.version);
        let restore = move |window: &mut Window, cx: &mut App| match history::restore(
            &root,
            &dir,
            &id,
            version,
            epoch_now_ms(),
        ) {
            Ok(()) => layout_files::look_now(cx),
            Err(err) => toast_refused(window, cx, format!("Restore failed: {err}")),
        };
        MenuItem::item(gone.id, restore).right(label)
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::areas::tests::{at, draw, window};
    use crate::workspace::side_panel::SideTab;
    use gpui::{
        Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    };
    use manifold_core::window_layout::DEFAULT_JSON;
    use std::path::{Path, PathBuf};

    /// Files at the right of the panes, no sidebar.
    const FOCUS: &str = r#"{"name":"Focus","header":["brand","space","layouts"],
        "body":{"row":["panes",{"tabs":["files"],"size":300}]}}"#;
    /// Files at the left; another size than `FOCUS`, so a look sees the change.
    const FOCUS_LEFT: &str = r#"{"name":"Focus","body":{"row":[{"tabs":["files"]},"panes"]}}"#;

    fn layouts_in(dir: &Path) -> PathBuf {
        let layouts = dir.join(layout_files::FOLDER);
        std::fs::create_dir_all(&layouts).unwrap();
        layouts
    }

    fn write(dir: &Path, id: &str, text: &str) {
        std::fs::write(layouts_in(dir).join(format!("{id}.json")), text).unwrap();
    }

    /// The layouts folder `dir` as the start reads it.
    fn open(dir: &Path, cx: &mut VisualTestContext) {
        cx.update(|_, cx| cx.set_global(layout_files::open(Some(layouts_in(dir)))));
        draw(cx);
    }

    /// One look at the folder, taken in as the watch takes it.
    fn look_again(dir: &Path, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let last = cx.global::<LayoutFiles>().look.clone();
            let next = layout_files::step(&layouts_in(dir), &last).expect("the folder changed");
            layout_files::take(next, cx);
        });
        draw(cx);
    }

    fn set(view: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
        let action = SetLayout { id: id.into() };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.set_layout(&action, window, cx)));
        draw(cx);
    }

    fn last_toast(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = manifold_ui::OverlayHost::for_window(window, cx)?;
            host.read(cx).last_toast().map(|text| text.to_string())
        })
    }

    fn shown(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, String) {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.layout_id.clone(), ws.layout.name.clone())
        })
    }

    fn in_use(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| layout_files::in_use(cx))
    }

    fn select_tab(view: &Entity<Workspace>, pane: u64, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(pane, window, cx)));
        draw(cx);
    }

    /// #940: WHEN a tab of a saved workspace with its own layout is active THEN the window shows
    /// that layout, and other tabs show the layout in use. Set from the workspace's menu, it
    /// shows at once in its tab.
    #[gpui::test]
    fn a_saved_workspaces_layout_shows_while_its_tab_is_active(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        select_tab(&view, 2, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.set_workspace_layout("w1", Some("focus".into()), window, cx)
            })
        });
        draw(cx);
        assert_eq!(shown(&view, cx), (Some("focus".to_owned()), "Focus".to_owned()));
        assert!(cx.debug_bounds("area-left").is_none(), "the workspace's layout is not drawn");
        select_tab(&view, 1, cx);
        assert_eq!(shown(&view, cx), (None, "Default".to_owned()));
        assert_eq!(in_use(cx), None, "the workspace's layout became the one in use");
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"));
        let entry = cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            workspaces::find(config, "w1").and_then(workspaces::layout_of).map(str::to_owned)
        });
        assert_eq!(entry.as_deref(), Some("focus"), "not in the workspace's entry");
    }

    /// #940: WHEN a saved workspace's layout is missing on this device THEN the layout in use
    /// shows and one short line says why, the first time only.
    #[gpui::test]
    fn a_missing_workspace_layout_shows_the_one_in_use_and_says_why(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        set(&view, "focus", cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| workspaces::set_layout(c, "w1", Some("gone")).unwrap())
        });
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"), "not the layout in use");
        let told = last_toast(cx);
        assert_eq!(told.as_deref(), Some("Layout \"gone\" is not on this device"));
        cx.update(|window, cx| manifold_ui::toast(window, cx, "between"));
        select_tab(&view, 1, cx);
        select_tab(&view, 2, cx);
        assert_eq!(last_toast(cx).as_deref(), Some("between"), "told twice");
    }

    /// #940: after the way back no workspace's own layout shows, until a layout is picked again.
    #[gpui::test]
    fn the_way_back_holds_over_a_workspaces_layout(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| workspaces::set_layout(c, "w1", Some("focus")).unwrap())
        });
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        draw(cx);
        select_tab(&view, 1, cx);
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0, None, "the workspace's layout is back after the way back");
        set(&view, "", cx);
        select_tab(&view, 1, cx);
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"), "a pick did not end the way back");
    }

    /// #940: with a workspace's own layout, the window follows the file it wants or shows: a pick
    /// from the menu holds over a save of the workspace's file; that file gone leaves the layout
    /// in use, which then follows its own changes.
    #[gpui::test]
    fn a_workspaces_layout_file_is_followed_as_it_changes(cx: &mut TestAppContext) {
        const WIDE: &str = r#"{"name":"Wide","body":"panes"}"#;
        const WIDE_FILES: &str = r#"{"name":"Wide","body":{"row":["panes",{"tabs":["files"]}]}}"#;
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        write(tmp.path(), "wide", WIDE);
        open(tmp.path(), cx);
        set(&view, "focus", cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| workspaces::set_layout(c, "w1", Some("wide")).unwrap())
        });
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("wide"));
        // A pick holds over a save of the workspace's file.
        set(&view, "focus", cx);
        write(tmp.path(), "wide", WIDE_FILES);
        look_again(tmp.path(), cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"), "the pick did not hold");
        select_tab(&view, 1, cx);
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("wide"));
        // The workspace's file gone: the layout in use, and the line.
        std::fs::remove_file(layouts_in(tmp.path()).join("wide.json")).unwrap();
        look_again(tmp.path(), cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus"), "not the layout in use");
        assert_eq!(last_toast(cx).as_deref(), Some("Layout \"wide\" not found"));
        // The layout in use, shown in its place, follows its own changes.
        write(tmp.path(), "focus", FOCUS_LEFT);
        look_again(tmp.path(), cx);
        assert!(at("side-tab-files", cx).right() < at("area-panes", cx).left(), "not followed");
    }

    /// Files and Memory at the right, with a toggle; a key the app does not know.
    const NOTES: &str = r#"{"name":"Notes","mine":1,"header":["brand","space",{"toggle":"notes"}],
        "body":{"row":["panes",{"id":"notes","tabs":["files","memory"],"size":300}]}}"#;

    fn file(dir: &Path, id: &str) -> serde_json::Value {
        let text = std::fs::read_to_string(layouts_in(dir).join(format!("{id}.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// #940: a divider dragged in a layout file resizes the node beside it while it is dragged,
    /// and the file gets the size once it is let go; the window stays as the drag left it.
    #[gpui::test]
    fn a_divider_drag_in_a_layout_file_writes_its_size(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        assert_eq!(f32::from(at("area-notes", cx).size.width), 300.0);
        let grip = at("node-divider-#notes", cx).center();
        cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        // 60 px to the left, in the gap under the cards, where nothing else takes the pointer.
        let to = point(grip.x - px(60.0), px(896.0));
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
        assert_eq!(f32::from(at("area-notes", cx).size.width), 360.0, "not resized by the drag");
        assert_eq!(file(tmp.path(), "notes")["body"]["row"][1]["size"], 300, "written too early");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        let saved = file(tmp.path(), "notes");
        assert_eq!(saved["body"]["row"][1]["size"], 360);
        assert_eq!(saved["mine"], 1, "a key the app does not know is gone");
        assert_eq!(f32::from(at("area-notes", cx).size.width), 360.0, "the window jumped");
        assert_eq!(shown(&view, cx), (Some("notes".to_owned()), "Notes".to_owned()));
        assert_eq!(last_toast(cx), None);
        // The file's next version rules again: the drag's size does not hold over it.
        write(tmp.path(), "notes", &NOTES.replace("300", "320"));
        look_again(tmp.path(), cx);
        assert_eq!(f32::from(at("area-notes", cx).size.width), 320.0);
    }

    /// #940: a divider's drag begun on the file as it was ends when another saves it meanwhile:
    /// letting go writes nothing over what they saved.
    #[gpui::test]
    fn a_divider_drag_ends_when_the_file_changes_under_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        let grip = at("node-divider-#notes", cx).center();
        cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        let to = point(grip.x - px(60.0), px(896.0));
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
        let theirs = NOTES.replace("300", "280");
        write(tmp.path(), "notes", &theirs);
        look_again(tmp.path(), cx);
        // The pointer goes on moving before it lets go.
        let to = point(to.x - px(10.0), to.y);
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        assert_eq!(
            file(tmp.path(), "notes"),
            serde_json::from_str::<serde_json::Value>(&theirs).unwrap()
        );
        assert_eq!(f32::from(at("area-notes", cx).size.width), 280.0);
    }

    /// #940: a toggle's click writes `hidden` into the layout file, and the node keeps what the
    /// user left in it (its tab) when that write comes back.
    #[gpui::test]
    fn a_toggle_in_a_layout_file_writes_hidden(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        let memory = at("side-tab-memory", cx).center();
        cx.simulate_click(memory, Modifiers::none());
        draw(cx);
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("area-notes").is_none(), "the toggle did not hide it");
        let saved = file(tmp.path(), "notes");
        assert_eq!(saved["body"]["row"][1]["hidden"], true);
        assert_eq!(saved["body"]["row"][1]["size"], 300);
        assert_eq!(saved["mine"], 1, "a key the app does not know is gone");
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, Modifiers::none());
        draw(cx);
        assert!(file(tmp.path(), "notes")["body"]["row"][1].get("hidden").is_none());
        assert!(cx.debug_bounds("area-notes").is_some(), "the toggle did not show it again");
        let drawn = cx.update(|_, cx| view.read(cx).side.drawn.clone());
        assert!(drawn.contains(&SideTab::Memory), "its own write started the node anew");
        assert_eq!(last_toast(cx), None);
    }

    /// #940: a file that no longer reads when the toggle is clicked is left as it is, and one
    /// short line says why; the toggle still acts for this run.
    #[gpui::test]
    fn a_toggle_writes_nothing_into_a_file_that_no_longer_reads(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        // Saved broken a moment ago: no look has read it yet.
        write(tmp.path(), "notes", "{");
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, Modifiers::none());
        draw(cx);
        let text = std::fs::read_to_string(layouts_in(tmp.path()).join("notes.json")).unwrap();
        assert_eq!(text, "{");
        let said = last_toast(cx).expect("a line says why");
        assert!(said.starts_with("Notes not saved: not JSON at line 1"), "{said}");
        assert!(cx.debug_bounds("area-notes").is_none(), "the toggle did not act");
    }

    /// Activity at the left, Files and Memory as tabs at the right.
    const PARTS: &str = r#"{"name":"Parts","header":["brand","space","layouts"],
        "body":{"row":[{"id":"act","block":"activity","size":260},"panes",
        {"id":"notes","tabs":["files","memory"],"size":300}]}}"#;

    fn arrange(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let action = super::super::arrange::Arrange;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_arrange(&action, window, cx)));
        draw(cx);
    }

    /// The head `head` pressed and dragged to `to`, and held there.
    fn drag_head(head: &'static str, to: Point<Pixels>, cx: &mut VisualTestContext) {
        let from = at(head, cx).center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        // Past the few pixels a press may slip: the drag begins.
        let slipped = from + point(px(6.0), px(6.0));
        cx.simulate_mouse_move(slipped, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
    }

    /// #940: WHEN the user drags a block by its head in Arrange THEN it lands where the preview
    /// showed and the layout file says so.
    #[gpui::test]
    fn a_head_dragged_in_arrange_lands_where_the_preview_showed(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        assert!(cx.debug_bounds("arrange-head-block-activity").is_none(), "heads without Arrange");
        arrange(&view, cx);
        assert!(cx.debug_bounds("arrange-done").is_some(), "no bar");
        assert!(cx.debug_bounds("arrange-head-item-0").is_some(), "no head in the header");
        // Onto the lower edge of the notes: beside them, below.
        let notes = at("area-notes", cx);
        let to = point(notes.center().x, notes.bottom() - px(20.0));
        drag_head("arrange-head-block-activity", to, cx);
        let preview = at("arrange-preview", cx);
        let near = |a: Pixels, b: Pixels| (a - b).abs() < px(10.0);
        assert!(near(preview.bottom(), notes.bottom()), "{preview:?} in {notes:?}");
        assert!(near(preview.top(), notes.center().y), "{preview:?} in {notes:?}");
        let row = |dir: &Path| file(dir, "parts")["body"]["row"].clone();
        assert_eq!(row(tmp.path()).as_array().unwrap().len(), 3, "written before the drop");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        let want = serde_json::json!(["panes", {"column": [{"tabs": ["files", "memory"]},
            {"id": "act", "block": "activity"}], "id": "notes", "size": 300}]);
        assert_eq!(row(tmp.path()), want);
        assert_eq!(last_toast(cx), None);
        assert!(cx.debug_bounds("arrange-preview").is_none(), "the preview stays");
        // Where the preview was: the lower half of the place the notes had.
        let landed = at("area-act", cx);
        assert!(near(landed.left(), preview.left()), "{landed:?} {preview:?}");
        assert!(near(landed.right(), preview.right()), "{landed:?} {preview:?}");
        assert!(near(landed.top(), preview.top()), "{landed:?} {preview:?}");
        assert!(near(landed.bottom(), preview.bottom()), "{landed:?} {preview:?}");
        assert_eq!(shown(&view, cx), (Some("parts".to_owned()), "Parts".to_owned()));
        // Arrange goes on after a drop, and ends with the way back.
        assert!(cx.debug_bounds("arrange-done").is_some(), "the drop ended Arrange");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        draw(cx);
        assert!(cx.debug_bounds("arrange-done").is_none(), "the way back left Arrange on");
    }

    /// #940: a head held over the middle of the panes shows where its pane opens, beside the
    /// active pane, and the drop opens it there.
    #[gpui::test]
    fn a_head_over_the_panes_shows_where_its_pane_opens(cx: &mut TestAppContext) {
        use manifold_core::window_layout::{Block, Place};
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        // A pane that draws as a card here (the test's terminals have no shell): the active one.
        let prompts = Place::of(Block::Prompts);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&prompts, window, cx)));
        draw(cx);
        arrange(&view, cx);
        let area = at("area-panes", cx);
        drag_head("arrange-head-block-memory", area.center(), cx);
        let preview = at("arrange-preview", cx);
        assert!(preview.size.width < area.size.width / 2.0, "{preview:?} in {area:?}");
        cx.simulate_mouse_up(area.center(), MouseButton::Left, Modifiers::none());
        draw(cx);
        let opened = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.block_of(ws.active).is_some_and(|p| p.block == Block::Memory));
            ws.drags.pane_bounds.get(&ws.active).map(|spot| spot.bounds.get())
        });
        let opened = opened.expect("the new pane is drawn");
        let near = |a: Pixels, b: Pixels| (a - b).abs() < px(10.0);
        let sides = |b: gpui::Bounds<Pixels>| [b.left(), b.right(), b.top(), b.bottom()];
        let same = sides(opened).into_iter().zip(sides(preview)).all(|(a, b)| near(a, b));
        assert!(same, "opened at {opened:?}, previewed at {preview:?}");
    }

    /// #940: a head's drag begun on the file as it was lands nowhere once another saved it.
    #[gpui::test]
    fn an_arrange_drag_lands_nowhere_once_the_file_changed(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        arrange(&view, cx);
        let notes = at("area-notes", cx);
        let to = point(notes.center().x, notes.bottom() - px(20.0));
        drag_head("arrange-head-block-activity", to, cx);
        assert!(cx.debug_bounds("arrange-preview").is_some(), "no preview");
        let theirs = PARTS.replace("300", "280");
        write(tmp.path(), "parts", &theirs);
        look_again(tmp.path(), cx);
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        let want: serde_json::Value = serde_json::from_str(&theirs).unwrap();
        assert_eq!(file(tmp.path(), "parts"), want);
        assert!(cx.debug_bounds("arrange-done").is_some(), "Arrange ended");
    }

    /// #940: a block this build does not draw in the body (a mod's) is not dropped there: no
    /// preview, and the file stays. Memory's head at the same place has one.
    #[gpui::test]
    fn a_block_the_body_cannot_draw_is_not_dropped_there(cx: &mut TestAppContext) {
        const MODDED: &str = r#"{"name":"Modded","header":["brand","mod:clock","memory","layouts"],
            "body":{"row":["panes","files"]}}"#;
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "modded", MODDED);
        open(tmp.path(), cx);
        set(&view, "modded", cx);
        arrange(&view, cx);
        let files = at("area-files", cx);
        let to = point(files.center().x, files.top() + px(12.0));
        drag_head("arrange-head-item-1", to, cx);
        assert!(
            cx.debug_bounds("arrange-preview").is_none(),
            "a mod's block previewed in the body"
        );
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        assert_eq!(
            file(tmp.path(), "modded"),
            serde_json::from_str::<serde_json::Value>(MODDED).unwrap()
        );
        drag_head("arrange-head-item-2", to, cx);
        assert!(cx.debug_bounds("arrange-preview").is_some(), "no preview at that place at all");
    }

    /// #940: a head dragged onto the header becomes an item where the mark showed.
    #[gpui::test]
    fn a_head_dragged_onto_the_header_becomes_an_item_there(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        arrange(&view, cx);
        // The left half of the brand's head: before it.
        let brand = at("arrange-head-item-0", cx);
        let to = point(brand.left() + px(3.0), brand.center().y);
        drag_head("arrange-head-block-activity", to, cx);
        let mark = at("arrange-mark", cx);
        assert!(mark.right() <= brand.left() + px(1.0), "{mark:?} at {brand:?}");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        let saved = file(tmp.path(), "parts");
        assert_eq!(saved["header"], serde_json::json!(["activity", "brand", "space", "layouts"]));
        assert_eq!(saved["body"]["row"].as_array().unwrap().len(), 2);
        assert_eq!(last_toast(cx), None);
        assert!(cx.debug_bounds("area-act").is_none(), "Activity is still in the body");
    }

    /// #940: WHEN the user arranges the default layout THEN a new layout file is made and the
    /// default stays as it was.
    #[gpui::test]
    fn arranging_the_default_goes_on_in_a_copy(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        open(tmp.path(), cx);
        assert_eq!(shown(&view, cx), (None, "Default".to_owned()));
        arrange(&view, cx);
        assert_eq!(shown(&view, cx), (Some("my-layout".to_owned()), "My layout".to_owned()));
        assert_eq!(in_use(cx).as_deref(), Some("my-layout"));
        let default: serde_json::Value = serde_json::from_str(DEFAULT_JSON).unwrap();
        assert_eq!(file(tmp.path(), "my-layout")["body"], default["body"]);
        // A drop changes the copy: the workspaces leave it.
        let stack = |dir: &Path| file(dir, "my-layout")["body"]["row"][0]["stack"].clone();
        let remove = at("arrange-remove", cx).center();
        drag_head("arrange-head-block-workspaces", remove, cx);
        cx.simulate_mouse_up(remove, MouseButton::Left, Modifiers::none());
        draw(cx);
        assert_eq!(stack(tmp.path()), serde_json::json!(["tabs", "account"]));
        assert_eq!(last_toast(cx), None);
        // Done ends it. The default is as it was, and arranging it again makes another copy.
        let done = at("arrange-done", cx).center();
        cx.simulate_click(done, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("arrange-done").is_none(), "Done left Arrange on");
        set(&view, "", cx);
        let layout = cx.update(|_, cx| (*view.read(cx).layout).clone());
        assert_eq!(layout, default_layout());
        // The copy takes the sidebar as this device has it.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = 264.0));
        arrange(&view, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("my-layout-2"));
        assert_eq!(file(tmp.path(), "my-layout-2")["body"]["row"][0]["size"], 264);
        assert_eq!(stack(tmp.path()), serde_json::json!(["tabs", "account"]));
    }

    /// #992: WHEN the user ends Arrange with Done THEN the keyboard is in the active pane, and a
    /// click on the title bar's Layouts button opens its menu.
    #[gpui::test]
    fn done_gives_the_keys_back_to_the_pane(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        arrange(&view, cx);
        let done = at("arrange-done", cx).center();
        cx.simulate_click(done, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("arrange-done").is_none(), "Done left Arrange on");
        let in_pane = cx.update(|window, cx| {
            let ws = view.read(cx);
            // The window's panes are agent panes.
            ws.agent_focus(ws.active, cx).is_focused(window)
        });
        assert!(in_pane, "the keys stayed on the Done button");
        let layouts = at("tool-layouts", cx).center();
        cx.simulate_click(layouts, Modifiers::none());
        draw(cx);
        let open = cx.update(|window, cx| {
            let host = manifold_ui::OverlayHost::for_window(window, cx).unwrap();
            host.read(cx).menu_open()
        });
        assert!(open, "the Layouts menu did not open after Done");
    }

    /// #992: Done leaves a document over the panes, and Home, in front; the title bar's
    /// Layouts menu opens after it all the same.
    #[gpui::test]
    fn done_leaves_a_document_or_home_in_front(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "parts", PARTS);
        open(tmp.path(), cx);
        set(&view, "parts", cx);
        let menu_opens = |cx: &mut VisualTestContext| {
            let layouts = at("tool-layouts", cx).center();
            cx.simulate_click(layouts, Modifiers::none());
            draw(cx);
            let open = cx.update(|window, cx| {
                let host = manifold_ui::OverlayHost::for_window(window, cx).unwrap();
                let open = host.read(cx).menu_open();
                host.update(cx, |h, cx| h.close_menu(cx));
                open
            });
            draw(cx);
            open
        };
        // A document over the panes.
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.dispatch_action(crate::workspace::side_panel::OpenTestDoc);
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).side.front().is_some()), "no document");
        arrange(&view, cx);
        let done = at("arrange-done", cx).center();
        cx.simulate_click(done, Modifiers::none());
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).side.front().is_some()), "Done hid the document");
        assert!(menu_opens(cx), "the Layouts menu did not open after Done over a document");
        // Home, over that document, which stays in front of the panes under it.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        draw(cx);
        arrange(&view, cx);
        let done = at("arrange-done", cx).center();
        cx.simulate_click(done, Modifiers::none());
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).page.is_some()), "Done closed Home");
        assert!(menu_opens(cx), "the Layouts menu did not open after Done over Home");
    }

    /// #940: the user acted on the layout shown. A file another saved since the last look, which
    /// reads as another layout now, is left as it is: one line says so, and it shows at once.
    #[gpui::test]
    fn an_edit_is_refused_while_the_file_reads_as_another_layout(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        // Saved a moment ago with one more node before the notes: no look has read it yet.
        let other = NOTES.replace(r#"["panes","#, r#"["panes","activity","#);
        write(tmp.path(), "notes", &other);
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, Modifiers::none());
        draw(cx);
        let text = std::fs::read_to_string(layouts_in(tmp.path()).join("notes.json")).unwrap();
        assert_eq!(text, other, "written into another's save");
        let said = last_toast(cx);
        assert_eq!(said.as_deref(), Some("Notes not saved: changed on disk, try again"));
        assert!(cx.debug_bounds("area-activity").is_some(), "that version does not show");
    }

    /// #940: a layout file picked arranges the window as it says, at once, and stays in use.
    #[gpui::test]
    fn a_picked_layout_file_arranges_the_window(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        assert!(cx.debug_bounds("area-left").is_some(), "the default has a sidebar");
        set(&view, "focus", cx);
        assert!(cx.debug_bounds("area-left").is_none(), "a sidebar is drawn");
        assert!(at("side-tab-files", cx).left() > at("area-panes", cx).right());
        assert_eq!(in_use(cx).as_deref(), Some("focus"));
        set(&view, "", cx);
        assert_eq!(shown(&view, cx), (None, "Default".to_owned()));
        assert_eq!(in_use(cx), None);
    }

    /// #940: the file in use changed on disk shows without a restart (the watch looks every
    /// second: within two).
    #[gpui::test]
    fn a_change_on_disk_shows_without_a_restart(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        set(&view, "focus", cx);
        write(tmp.path(), "focus", FOCUS_LEFT);
        look_again(tmp.path(), cx);
        assert!(at("side-tab-files", cx).right() < at("area-panes", cx).left());
        assert_eq!(last_toast(cx), None);
        assert!(crate::theme_files::WATCH_EVERY.as_secs() <= 1);
    }

    /// #940: a refused save keeps the last good layout, says why in one line, and the problems
    /// file names where.
    #[gpui::test]
    fn a_broken_save_keeps_the_last_good_layout(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        set(&view, "focus", cx);
        write(tmp.path(), "focus", r#"{"body":{"row":["panes","panes"]}}"#);
        look_again(tmp.path(), cx);
        assert_eq!(shown(&view, cx), (Some("focus".into()), "Focus".into()));
        assert!(at("side-tab-files", cx).left() > at("area-panes", cx).right());
        let said = last_toast(cx).expect("a toast says why");
        assert_eq!(said, "Focus: body.row[1]: \"panes\" appears twice");
        let text = std::fs::read_to_string(layouts_in(tmp.path()).join("PROBLEMS.txt")).unwrap();
        assert!(text.contains("focus.json: body.row[1]: \"panes\" appears twice"), "{text}");
    }

    /// Review focus: the start opens in the layout file in use; one that never read good opens
    /// in the default, and one line at the start says why.
    #[gpui::test]
    fn the_start_opens_in_the_layout_in_use(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        write(tmp.path(), "broken", "{");
        open(tmp.path(), cx);
        let start = |id: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                layout_files::set_in_use(cx, Some(id));
                let (id, layout) = at_start(cx);
                (id, layout.name)
            })
        };
        assert_eq!(start("focus", cx), (Some("focus".into()), "Focus".into()));
        assert_eq!(start("broken", cx), (None, "Default".into()));
        assert_eq!(last_toast(cx), None);
        // #1180: with a shipped file set aside at the same start, both lines show. #1182,
        // Acceptance: WHEN the app starts with something to tell THEN the notice stays long
        // enough to be read: until closed.
        let aside = "Clock was edited: kept as manifold-clock-edited".to_owned();
        cx.update(|_, cx| cx.set_global(crate::shipped::Notices(vec![aside.clone()])));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.layout_at_start(window, cx)));
        let said: Vec<(String, u64)> = cx.update(|_, cx| {
            let cards = view.read(cx).notices.all();
            cards.iter().map(|c| (c.notice.body.clone(), c.until)).collect()
        });
        let [(first, until), (second, _)] = &said[..] else { panic!("{said:?}") };
        assert_eq!((first, *until), (&aside, u64::MAX), "it stays until closed");
        assert!(second.starts_with("broken: not JSON at line 1"), "{said:?}");
    }

    /// #940: a layout without the panes, or with them twice, is refused: the window keeps its own.
    #[gpui::test]
    fn a_layout_without_panes_is_refused(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "none", r#"{"body":{"row":["files"]}}"#);
        write(tmp.path(), "twice", r#"{"body":{"row":["panes","panes"]}}"#);
        open(tmp.path(), cx);
        for id in ["none", "twice"] {
            set(&view, id, cx);
            assert_eq!(shown(&view, cx), (None, "Default".to_owned()), "{id}");
            assert_eq!(in_use(cx), None, "{id}");
        }
        assert!(cx.debug_bounds("area-left").is_some());
        assert_eq!(last_toast(cx).as_deref(), Some("twice: body.row[1]: \"panes\" appears twice"));
    }

    /// Review focus: the file in use deleted shows the default and keeps the setting, so the
    /// layout comes back with the file; at a start without it, one line says so.
    #[gpui::test]
    fn a_deleted_file_shows_the_default_and_keeps_the_setting(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        set(&view, "focus", cx);
        std::fs::remove_file(layouts_in(tmp.path()).join("focus.json")).unwrap();
        look_again(tmp.path(), cx);
        assert_eq!(shown(&view, cx), (None, "Default".to_owned()));
        assert_eq!(in_use(cx).as_deref(), Some("focus"), "the setting stays");
        assert_eq!(last_toast(cx).as_deref(), Some("Layout \"focus\" not found"));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.layout_at_start(window, cx)));
        let said = cx.update(|_, cx| view.read(cx).notices.all().last().cloned());
        assert_eq!(said.map(|c| c.notice.body), Some("Layout \"focus\" not found".to_owned()));
        write(tmp.path(), "focus", FOCUS);
        look_again(tmp.path(), cx);
        assert_eq!(shown(&view, cx), (Some("focus".into()), "Focus".into()));
    }

    /// #940: the key steps through the default and the files, by name, and back to the default.
    #[gpui::test]
    fn next_layout_steps_through_default_and_the_files(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "b", r#"{"name":"Beta","body":"panes"}"#);
        write(tmp.path(), "a", r#"{"name":"Zeta","body":"panes"}"#);
        open(tmp.path(), cx);
        let mut names = Vec::new();
        for _ in 0..3 {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.next_layout(&NextLayout, window, cx))
            });
            names.push(shown(&view, cx).1);
        }
        assert_eq!(names, ["Beta", "Zeta", "Default"]);
        assert_eq!(last_toast(cx).as_deref(), Some("Layout: Default"));
    }

    /// #940: the header's menu lists the layouts with a ✓ on the one showing, and a pick shows it.
    #[gpui::test]
    fn the_header_menu_switches_the_layout(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus", FOCUS);
        open(tmp.path(), cx);
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.layouts_menu_items(cx)));
        let rows: Vec<(String, bool)> = items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Item { label, current, .. } => Some((label.to_string(), *current)),
                _ => None,
            })
            .collect();
        // #1188: WHEN the layouts menu is long THEN its actions stay reachable
        // without scrolling: they come before the list.
        let want = [
            ("Open folder", false),
            ("Duplicate", false),
            ("Arrange", false),
            ("Default", true),
            ("Focus", false),
        ];
        assert_eq!(rows, want.map(|(l, c)| (l.to_owned(), c)));
        let focus = items.iter().rev().find(|i| matches!(i, MenuItem::Item { .. }));
        let Some(MenuItem::Item { on_select, .. }) = focus else { panic!("{:?}", rows) };
        let on_select = on_select.clone();
        cx.update(|window, cx| on_select(window, cx));
        draw(cx);
        assert_eq!(shown(&view, cx), (Some("focus".into()), "Focus".into()));
        assert!(at("tool-layouts", cx).size.width > gpui::px(0.0));
    }

    /// A clock floating at the top right of the body, and Files as a drawer at the left.
    const FLOATS: &str = r#"{"name":"Floats","body":{"row":["panes"],"float":[
        {"block":"mod:clock","edge":"top","align":"end","width":200,"height":80},
        {"block":"files","edge":"left","align":"center","width":240,"height":300,"peek":6}]}}"#;

    /// #1023: WHEN a layout puts a floating block at an edge THEN it shows there over the
    /// content and takes its own clicks.
    #[gpui::test]
    fn a_floating_block_shows_at_its_edge_and_takes_its_clicks(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let go = "manifold.show({ button: 'Go', onClick: () => manifold.show('clicked') });";
        let said = crate::workspace::mod_parts::tests::mods_on(tmp.path(), &[("clock", go)], cx);
        write(tmp.path(), "floats", FLOATS);
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        crate::workspace::mod_parts::tests::pump(&said, cx, "the clock's view", |cx| {
            cx.debug_bounds("button:mod-clock-button-1").is_some()
        });
        let (float, panes) = (at("float-mod:clock", cx), at("area-panes", cx));
        assert_eq!((f32::from(float.size.width), f32::from(float.size.height)), (200.0, 80.0));
        assert!(float.right() <= panes.right() && float.right() > panes.right() - px(40.0));
        assert!(float.top() >= panes.top() && float.top() < panes.top() + px(40.0), "{float:?}");
        let button = at("button:mod-clock-button-1", cx).center();
        cx.simulate_click(button, Modifiers::none());
        crate::workspace::mod_parts::tests::pump(&said, cx, "the click", |cx| {
            cx.update(|_, cx| {
                matches!(&cx.global::<crate::mods::Mods>().mods["clock"].view,
                    Some(manifold_mods::view::Node::Text { text, .. }) if text == "clicked")
            })
        });
    }

    /// #1023: WHEN the user drags a floating block and lets go THEN it springs to the nearest
    /// edge and third, and is there after a restart.
    #[gpui::test]
    fn a_dropped_float_springs_to_the_nearest_edge_and_stays(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let _said = crate::workspace::mod_parts::tests::mods_on(tmp.path(), &[("clock", "")], cx);
        write(tmp.path(), "floats", FLOATS);
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        let (float, panes) = (at("float-mod:clock", cx), at("area-panes", cx));
        // Taken by its corner and let go near the bottom left of the body.
        let from = float.origin + point(px(4.0), px(4.0));
        let to = point(panes.left() + px(60.0), panes.bottom() - px(30.0));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        draw(cx);
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        draw(cx);
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        let saved = file(tmp.path(), "floats");
        let float = &saved["body"]["float"][0];
        assert_eq!(
            (&float["edge"], &float["align"]),
            (&serde_json::json!("bottom"), &serde_json::json!("start"))
        );
        let dropped = at("float-mod:clock", cx);
        assert!(dropped.left() < panes.left() + px(40.0), "{dropped:?}");
        assert!(dropped.bottom() > panes.bottom() - px(40.0), "{dropped:?}");
        // A restart: nothing of this run is left, the file is read anew. It is there.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.floats.clear()));
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        assert_eq!(at("float-mod:clock", cx), dropped);
    }

    /// #1023: WHEN a floating block has `peek` THEN only that many pixels show until the pointer
    /// is on it, then it slides out, and back a moment after the pointer leaves.
    #[gpui::test]
    fn a_peeking_drawer_slides_out_while_the_pointer_is_on_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "floats", FLOATS);
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        let panes = at("area-panes", cx);
        let shows =
            |cx: &mut VisualTestContext| f32::from(at("float-files", cx).right() - panes.left());
        assert_eq!(shows(cx), 6.0, "more than its peek shows");
        let hover = |on: bool, cx: &mut VisualTestContext| {
            let key = cx.update(|_, cx| view.read(cx).layout.body.floats[1].node.key.clone());
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.hover_float(&key, on, cx)));
            draw(cx);
        };
        hover(true, cx);
        assert_eq!(shows(cx), 240.0, "it did not slide out");
        hover(false, cx);
        assert_eq!(shows(cx), 240.0, "it went back at once");
        std::thread::sleep(std::time::Duration::from_millis(
            manifold_core::floating::LINGER_MS + 50,
        ));
        draw(cx);
        assert_eq!(shows(cx), 6.0, "it did not go back");
    }

    /// #1023: WHEN a drawer holds Files THEN its button and Ctrl+K slide that one out,
    /// and back in, instead of opening a second beside it.
    #[gpui::test]
    fn the_files_button_slides_its_drawer_out(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "floats", FLOATS);
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        let left = at("area-panes", cx).left();
        let press = |cx: &mut VisualTestContext| {
            let files = crate::workspace::ShowBlock { block: "files".into() };
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.show_block_action(&files, window, cx))
            });
            draw(cx);
            assert!(cx.debug_bounds("dropdown-files").is_none(), "a second Files view");
            f32::from(at("float-files", cx).right() - left)
        };
        assert_eq!(press(cx), 240.0, "the drawer stays in");
        assert_eq!(press(cx), 6.0, "a second press leaves it out");
        // What shows a tab (a file's link, the memory of a pane) finds it there too.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.show_tab(SideTab::Files)));
        draw(cx);
        assert_eq!(f32::from(at("float-files", cx).right() - left), 240.0);
        assert!(cx.debug_bounds("dropdown-files").is_none(), "a second Files view");
    }

    /// #1023: WHEN a float holds the Office or SFTP THEN its view is made and shows,
    /// and its button hides and shows it.
    #[gpui::test]
    fn a_floating_office_and_sftp_have_their_views(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let text = r#"{"name":"Floats","body":{"row":["panes"],"float":[
            {"block":"office","edge":"top","width":400,"height":300},
            {"block":"sftp","edge":"left","width":400,"height":300}]}}"#;
        write(tmp.path(), "floats", text);
        open(tmp.path(), cx);
        set(&view, "floats", cx);
        draw(cx);
        let views = cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.office_view.is_some(), ws.sftp_view.is_some())
        });
        assert_eq!(views, (true, true), "a float's card stays empty");
        let press = |cx: &mut VisualTestContext| {
            let office = crate::workspace::ShowBlock { block: "office".into() };
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.show_block_action(&office, window, cx))
            });
            draw(cx);
            cx.debug_bounds("float-office").is_some()
        };
        assert!(!press(cx), "its button does not hide it");
        assert!(press(cx), "its button does not bring it back");
    }

    /// Runs the menu row `items[at]` as its click does.
    fn click_row(items: Vec<MenuItem>, at: usize, cx: &mut VisualTestContext) {
        let Some(MenuItem::Item { on_select, .. }) = items.into_iter().nth(at) else {
            panic!("no row {at}");
        };
        cx.update(|window, cx| on_select(window, cx));
        draw(cx);
    }

    /// Acceptance (#1024): WHEN the user duplicates a shipped layout THEN a copy under a new name
    /// shows, and an update never changes it (the update's half: `shipped::tests`).
    #[gpui::test]
    fn duplicate_shows_a_copy_that_is_the_users(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        assert!(crate::shipped::test_install_all(tmp.path()).is_empty());
        open(tmp.path(), cx);
        set(&view, "manifold-focus", cx);
        let action = Duplicate { mod_id: String::new() };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.duplicate(&action, window, cx)));
        draw(cx);
        assert_eq!(shown(&view, cx), (Some("focus-copy".into()), "Focus copy".into()));
        assert_eq!(in_use(cx).as_deref(), Some("focus-copy"));
        assert_eq!(file(tmp.path(), "focus-copy")["from"], "manifold-focus");
        assert_eq!(last_toast(cx).as_deref(), Some("Layout: Focus copy"));
        // In the picker's list too.
        let (name, _) = cx.update(|_, cx| duplicate_choices(cx));
        assert_eq!(name, "Focus copy");
    }

    /// #1024: the app's own write to a shipped layout (a drag, a toggle, Arrange) goes into a copy
    /// of the user's, which then shows; the shipped file stays as shipped.
    #[gpui::test]
    fn a_change_to_a_shipped_layout_goes_into_a_copy(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        crate::shipped::test_install_all(tmp.path());
        open(tmp.path(), cx);
        set(&view, "manifold-focus", cx);
        let edit = |_: &str, text: &str| Ok(text.replace("360", "380"));
        let ok = cx.update(|window, cx| view.update(cx, |ws, cx| ws.edit_layout(edit, window, cx)));
        draw(cx);
        assert!(ok);
        let shipped = layouts_in(tmp.path()).join("manifold-focus.json");
        assert_eq!(
            std::fs::read_to_string(shipped).unwrap(),
            manifold_core::window_layout::EXAMPLE_JSON
        );
        assert_eq!(file(tmp.path(), "focus-copy")["body"]["row"][1]["size"], 380);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus-copy"));
        // Never written by the app itself.
        let refused = cx.update(|_, cx| layout_files::edit("manifold-focus", |t| Ok(t.into()), cx));
        assert!(refused.is_err());
    }

    /// #1024: a change to a saved workspace's shipped layout goes into one copy, which becomes
    /// that workspace's; the layout in use stays, and a later change reuses the copy.
    #[gpui::test]
    fn a_workspaces_shipped_layout_is_changed_in_one_copy(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        crate::shipped::test_install_all(tmp.path());
        open(tmp.path(), cx);
        cx.update(|_, cx| {
            let set = |c: &serde_json::Map<String, serde_json::Value>| {
                workspaces::set_layout(c, "w1", Some("manifold-focus")).unwrap()
            };
            crate::config::update(cx, set)
        });
        select_tab(&view, 2, cx);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("manifold-focus"));
        let edit = |_: &str, text: &str| Ok(text.replace("360", "380"));
        for _ in 0..2 {
            let ok =
                cx.update(|window, cx| view.update(cx, |ws, cx| ws.edit_layout(edit, window, cx)));
            draw(cx);
            assert!(ok);
        }
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus-copy"));
        assert!(!layouts_in(tmp.path()).join("focus-copy-2.json").exists(), "a second copy");
        assert_eq!(in_use(cx), None, "the layout in use changed");
        let own = cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            workspaces::layout_of(workspaces::find(config, "w1").unwrap()).map(str::to_owned)
        });
        assert_eq!(own.as_deref(), Some("focus-copy"));
        // Picked again by hand, then changed: the same copy.
        select_tab(&view, 1, cx);
        set(&view, "manifold-focus", cx);
        let ok = cx.update(|window, cx| view.update(cx, |ws, cx| ws.edit_layout(edit, window, cx)));
        draw(cx);
        assert!(ok);
        assert_eq!(shown(&view, cx).0.as_deref(), Some("focus-copy"));
        assert!(!layouts_in(tmp.path()).join("focus-copy-2.json").exists(), "a second copy");
    }

    /// Acceptance (#1024): WHEN a layout or a mod is saved THEN its earlier version can be
    /// restored with one click (the layout's half: the layouts menu's History).
    #[gpui::test]
    fn the_layouts_history_brings_an_earlier_version_back(cx: &mut TestAppContext) {
        use crate::theme_history as history;
        use manifold_core::theme_history::Kind;
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let older = NOTES.replace("300", "320");
        let root = history::root(&layouts_in(tmp.path())).unwrap();
        let now = epoch_now_ms();
        history::record(&root, "notes", &older, Kind::Save, now - 200_000).unwrap();
        history::record(&root, "notes", NOTES, Kind::Save, now - 100_000).unwrap();
        write(tmp.path(), "notes", NOTES);
        open(tmp.path(), cx);
        set(&view, "notes", cx);
        let items = cx.update(|_, cx| view.read(cx).history_items(cx));
        let checked: Vec<bool> =
            items.iter().map(|i| matches!(i, MenuItem::Item { current: true, .. })).collect();
        assert_eq!(checked, [true, false], "the newest first, checked");
        click_row(items, 1, cx);
        assert_eq!(file(tmp.path(), "notes")["body"]["row"][1]["size"], 320);
        assert_eq!(f32::from(at("area-notes", cx).size.width), 320.0, "not shown at once");
        // A save is kept as a version too.
        let entries = history::entries(&root, "notes");
        let kinds: Vec<Kind> = entries.into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Save, Kind::Save, Kind::Restore]);
        // Manifold's own: no history.
        crate::shipped::test_install_all(tmp.path());
        cx.update(|_, cx| layout_files::look_now(cx));
        draw(cx);
        set(&view, "manifold-focus", cx);
        assert!(cx.update(|_, cx| view.read(cx).history_items(cx)).is_empty());
    }

    /// #1178: WHEN the layout in use is broken at start THEN its History is reachable
    /// and a version can be brought back. WHEN a layout file was deleted THEN its earlier
    /// versions can be brought back from the app (the layouts menu's Deleted).
    #[gpui::test]
    fn a_broken_or_deleted_layout_comes_back_from_its_history(cx: &mut TestAppContext) {
        use crate::theme_history as history;
        use manifold_core::theme_history::Kind;
        let (view, cx) = window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let root = history::root(&layouts_in(tmp.path())).unwrap();
        let now = epoch_now_ms();
        history::record(&root, "notes", NOTES, Kind::Save, now - 100_000).unwrap();
        write(tmp.path(), "notes", "{");
        open(tmp.path(), cx);
        cx.update(|_, cx| layout_files::set_in_use(cx, Some("notes")));
        assert_eq!(shown(&view, cx), (None, "Default".to_owned()));
        let items = cx.update(|_, cx| view.read(cx).history_items(cx));
        assert_eq!(items.len(), 1, "no History for the broken file in use");
        click_row(items, 0, cx);
        assert_eq!(file(tmp.path(), "notes")["body"]["row"][1]["size"], 300);
        // Deleted: listed, and back with a click.
        history::record(&root, "gone", NOTES, Kind::Save, now - 50_000).unwrap();
        history::mark_deleted(&root, "gone", now - 10_000).unwrap();
        let deleted = cx.update(|_, cx| deleted_items(cx));
        assert_eq!(deleted.len(), 1, "the deleted layout is not listed");
        click_row(deleted, 0, cx);
        assert!(layouts_in(tmp.path()).join("gone.json").is_file(), "not brought back");
        assert!(cx.update(|_, cx| deleted_items(cx)).is_empty());
    }
}
