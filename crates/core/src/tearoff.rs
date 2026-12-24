//! Tearing a pane off into its own window (#466, Electron's gotcha #27), UI-free: when a drag
//! tears off and what the window says (`src/shared/tearoff.ts`), how the pane leaves its tab's
//! tree (`detachPane` in `src/renderer/layout-view.ts`; the way back is
//! [`crate::layout::Tabs::attach_pane`]) and the window floors (`src/shared/window-min.ts`), all
//! at 1d9af70f.
//!
//! Electron's window names and its `allowsPaneWindow` gate are not here: they exist because there
//! a renderer that shows untrusted terminal output asks for the window with `window.open`. This
//! app opens its windows itself, so there is no name to keep unique and no request to let through.

use crate::tree::{Node, all_leaf_ids, close_leaf, find_leaf};
use crate::workspaces::find;
use serde_json::{Map, Value};

type Config = Map<String, Value>;

/// The end of a drag of a pane's header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragEnd {
    /// Shift was held during the drag. Latched while dragging: in Electron the event at the end
    /// of a drag carries no modifier at all.
    pub shift: bool,
    /// Something took the drop, e.g. a tab in the sidebar.
    pub taken: bool,
    /// Where the drag was let go, in screen coordinates.
    pub at: (f32, f32),
}

/// Where the new window opens: where the user let go. `None` without Shift (a plain drag) and
/// when something took the drop: that already moved the pane, tearing it off too would move it
/// twice.
pub fn should_tear_off(e: DragEnd) -> Option<(f32, f32)> {
    (e.shift && !e.taken).then_some(e.at)
}

/// The size a torn-off pane's window opens at, at least (Electron's `openPaneWindow`). Not the
/// floor for resizing it afterwards: that is [`PANE_WINDOW_MIN`].
pub const PANE_WINDOW_OPEN_MIN: (f32, f32) = (640.0, 420.0);

/// The window for a pane torn off at `at` ([`should_tear_off`]) whose card measured `size`:
/// (x, y, width, height), the pane's size but never below [`PANE_WINDOW_OPEN_MIN`]. Rounded as
/// JavaScript's `Math.round` does, .5 up: let go at x = -1920.5, left of the main screen, it opens
/// at -1920, where Rust's `round` says -1921.
pub fn pane_window_bounds(at: (f32, f32), size: (f32, f32)) -> (f32, f32, f32, f32) {
    let round = |v: f32| (v + 0.5).floor();
    let (min_w, min_h) = PANE_WINDOW_OPEN_MIN;
    (round(at.0), round(at.1), round(size.0).max(min_w), round(size.1).max(min_h))
}

/// What a torn-off pane's tab is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginKind {
    Workspace,
    Tab,
}

/// Where a torn-off pane came from. Its window is the one place a pane shows without the tab
/// strip, so its header and the OS window title (taskbar, Alt+Tab) say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub label: String,
    pub kind: OriginKind,
}

/// The origin of a pane from the tab `title` that shows workspace `workspace_id`: the workspace's
/// name, else the tab's title. A tab whose workspace is gone keeps running under its own title, so
/// that is its name here too. Asked again after a rename, so a window follows it.
pub fn origin(config: &Config, title: &str, workspace_id: Option<&str>) -> Origin {
    match workspace_id.filter(|id| !id.is_empty()).and_then(|id| find(config, id)) {
        Some(w) => Origin {
            label: w.get("name").and_then(Value::as_str).unwrap_or_default().into(),
            kind: OriginKind::Workspace,
        },
        None => Origin { label: title.into(), kind: OriginKind::Tab },
    }
}

/// The OS window title of a torn-off pane: the pane, then where it came from.
pub fn window_title(pane_title: &str, origin: Option<&Origin>) -> String {
    match origin {
        Some(o) => format!("{pane_title} · {}", o.label),
        None => pane_title.into(),
    }
}

/// What [`detach`] leaves.
#[derive(Clone, Debug, PartialEq)]
pub struct Detached {
    /// The leaf as it was in the tree, with the folder its shell was started in: its own `cwd`,
    /// else the tab's root. Its fields (name, colour, account, SSH target and session, start
    /// command, shell, own font size) are what comes back with the pane
    /// ([`crate::layout::Tabs::attach_pane`]).
    pub leaf: Node,
    /// The tab's tree without it, and the pane selected there; `None` when it was the last one.
    pub rest: Option<(Node, String)>,
}

/// Takes leaf `leaf_id` out of `tree`, in which `active` is selected; `root` is the tab's folder.
/// The selection stays unless it was this leaf; then the first pane left gets it. `None` for a
/// leaf the tree does not have and for a browser or agent pane, which never leaves its tab. When
/// the window then fails to open, the pane goes straight back rather than being left in no tree at
/// all. The
/// caller ends the tab's maximize first, as Electron's `clearMaximize()` does on both ways out and
/// in: a hidden pane leaving would otherwise keep the tab maximized.
pub fn detach(tree: &Node, active: &str, leaf_id: &str, root: &str) -> Option<Detached> {
    let found = find_leaf(tree, leaf_id)?;
    if crate::agent_pane::needs_no_shell(found) {
        return None;
    }
    // Electron's pane keeps the folder it was spawned in (`leaf.cwd || rootCwd`), never one a
    // `cd` reported, and writes that back.
    let mut leaf = found.clone();
    if leaf.get("cwd").and_then(Value::as_str).is_none_or(str::is_empty) {
        leaf["cwd"] = root.into();
    }
    let rest = close_leaf(tree, leaf_id).map(|rest| {
        let selected = if active == leaf_id {
            all_leaf_ids(&rest).first().copied().unwrap_or_default().to_string()
        } else {
            active.to_string()
        };
        (rest, selected)
    });
    Some(Detached { leaf, rest })
}

/// A floor for resizing a window (#977), Electron's numbers as measured there. Not a size the
/// window always has: a maximised window takes the screen's work area, however small.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowMin {
    pub width: f32,
    pub height: f32,
}

/// The main window. In Electron everything in it fit at this size, and Windows Snap keeps working:
/// half of a 1080p screen at 150 % is 640 wide.
pub const MAIN_WINDOW_MIN: WindowMin = WindowMin { width: 640.0, height: 480.0 };
/// A torn-off pane. In Electron: its header beside the caption buttons, and 8 rows at the default
/// font.
pub const PANE_WINDOW_MIN: WindowMin = WindowMin { width: 480.0, height: 200.0 };
/// The agent office. In Electron its scene dropped to 1x below it, where the figures were
/// unreadable.
pub const OFFICE_WINDOW_MIN: WindowMin = WindowMin { width: 560.0, height: 400.0 };

/// The SFTP window's size as it opens on a screen whose visible area is `area` (#541): 1040×660,
/// at most three quarters of the area so the screen shows around it, never under the window's
/// `min`, never over the area.
pub fn sftp_window_size(area: (f32, f32), min: (f32, f32)) -> (f32, f32) {
    let fit = |want: f32, room: f32, least: f32| want.min(room * 0.75).max(least).min(room);
    (fit(1040.0, area.0, min.0), fit(660.0, area.1, min.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::id_of;
    use serde_json::json;

    #[test]
    fn the_sftp_window_opens_smaller_than_the_screen() {
        let min = (720.0, 420.0);
        // A full HD screen: the default.
        assert_eq!(sftp_window_size((1920.0, 1040.0), min), (1040.0, 660.0));
        // A laptop at 150 %: three quarters of it.
        assert_eq!(sftp_window_size((1280.0, 680.0), min), (960.0, 510.0));
        // A small screen: the minimum, and never more than the screen.
        assert_eq!(sftp_window_size((800.0, 500.0), min), (720.0, 420.0));
        assert_eq!(sftp_window_size((700.0, 400.0), min), (700.0, 400.0));
    }

    const AT: (f32, f32) = (1200.0, 340.0);

    fn drag(shift: bool, taken: bool, at: (f32, f32)) -> Option<(f32, f32)> {
        should_tear_off(DragEnd { shift, taken, at })
    }

    #[test]
    fn tears_off_with_shift_when_nothing_took_the_drop() {
        assert_eq!(drag(true, false, AT), Some(AT));
        // Without Shift it is the plain drag.
        assert_eq!(drag(false, false, AT), None);
        // A tab that took the drop already moved the pane.
        assert_eq!(drag(true, true, AT), None);
        // The window opens where the user let go, on a screen left of the main one too.
        assert_eq!(drag(true, false, (-1920.0, 0.0)), Some((-1920.0, 0.0)));
    }

    fn named(label: &str, kind: OriginKind) -> Origin {
        Origin { label: label.into(), kind }
    }

    #[test]
    fn the_origin_is_the_workspace_else_the_tab() {
        let c = json!({"workspaces": [{"id": "w1", "name": "Manifold"},
            {"id": "w2", "name": "Blog"}]});
        let c = c.as_object().unwrap();
        assert_eq!(origin(c, "Manifold", Some("w1")), named("Manifold", OriginKind::Workspace));
        assert_eq!(origin(c, "Terminal 2", None), named("Terminal 2", OriginKind::Tab));
        // A workspace deleted while its tab stayed open: the tab runs on as a plain tab.
        assert_eq!(origin(c, "Old", Some("gone")), named("Old", OriginKind::Tab));
        assert_eq!(origin(c, "Odd", Some("")), named("Odd", OriginKind::Tab));
    }

    #[test]
    fn the_window_title_names_the_pane_and_where_it_came_from() {
        let o = named("Manifold", OriginKind::Workspace);
        assert_eq!(window_title("claude", Some(&o)), "claude · Manifold");
        assert_eq!(window_title("claude", None), "claude");
    }

    #[test]
    fn window_floors_are_pinned_and_a_child_is_smaller_than_the_main_window() {
        assert_eq!(MAIN_WINDOW_MIN, WindowMin { width: 640.0, height: 480.0 });
        assert_eq!(PANE_WINDOW_MIN, WindowMin { width: 480.0, height: 200.0 });
        assert_eq!(OFFICE_WINDOW_MIN, WindowMin { width: 560.0, height: 400.0 });
        for m in [PANE_WINDOW_MIN, OFFICE_WINDOW_MIN] {
            assert!(m.width < MAIN_WINDOW_MIN.width && m.height < MAIN_WINDOW_MIN.height);
        }
    }

    fn row() -> Node {
        json!({"type": "split", "id": "split-3", "direction": "row", "children": [
            {"type": "leaf", "id": "pane-1", "cwd": "/a"},
            {"type": "leaf", "id": "pane-2", "cwd": "/b", "name": "Anna", "color": "red",
                "fontSize": 16, "agentSession": "s1"}],
            "sizes": [0.5, 0.5]})
    }

    /// A tree as JSON text: `Value` equality ignores key order, the text does not.
    fn text(v: &Node) -> String {
        serde_json::to_string(v).unwrap()
    }

    #[test]
    fn the_window_opens_at_the_drop_with_the_panes_size_rounded_as_javascript_does() {
        // Math.round: .5 goes up, also left of the main screen.
        assert_eq!(
            pane_window_bounds((-1920.5, 100.4), (900.5, 700.49)),
            (-1920.0, 100.0, 901.0, 700.0)
        );
        // A small pane opens at Electron's 640 x 420, not at the resize floor.
        assert_eq!(pane_window_bounds((10.0, 20.0), (300.0, 150.0)), (10.0, 20.0, 640.0, 420.0));
        assert!(PANE_WINDOW_OPEN_MIN.1 > PANE_WINDOW_MIN.height);
    }

    #[test]
    fn detaching_keeps_the_leaf_and_moves_the_selection_only_off_itself() {
        let d = detach(&row(), "pane-1", "pane-2", "/r").unwrap();
        assert_eq!(d.leaf, row()["children"][1]);
        let (rest, active) = d.rest.unwrap();
        assert_eq!(text(&rest), text(&json!({"type": "leaf", "id": "pane-1", "cwd": "/a"})));
        assert_eq!(active, "pane-1");
        let (_, active) = detach(&row(), "pane-2", "pane-2", "/r").unwrap().rest.unwrap();
        assert_eq!(active, "pane-1");
        // The last pane leaves an empty tab.
        let one = json!({"type": "leaf", "id": "pane-1"});
        assert_eq!(detach(&one, "pane-1", "pane-1", "/r").unwrap().rest, None);
    }

    #[test]
    fn a_pane_leaving_a_nested_split_collapses_it_and_is_in_one_place_only() {
        // Electron: column[row[a, b] @ .3/.7, c] @ .4/.6 without the active b is column[a, c].
        let tree = json!({"type": "split", "id": "s1", "direction": "column", "children": [
            {"type": "split", "id": "s2", "direction": "row", "children": [
                {"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}], "sizes": [0.3, 0.7]},
            {"type": "leaf", "id": "c"}], "sizes": [0.4, 0.6]});
        let d = detach(&tree, "b", "b", "/r").unwrap();
        let (rest, active) = d.rest.unwrap();
        let want = json!({"type": "split", "id": "s1", "direction": "column", "children": [
            {"type": "leaf", "id": "a"}, {"type": "leaf", "id": "c"}], "sizes": [0.4, 0.6]});
        assert_eq!(text(&rest), text(&want));
        assert_eq!(active, "a");
        assert_eq!(id_of(&d.leaf), "b");
        assert!(find_leaf(&rest, "b").is_none());
    }

    #[test]
    fn a_pane_without_its_own_folder_runs_in_the_tabs() {
        let bare = json!({"type": "leaf", "id": "a"});
        let empty = json!({"type": "leaf", "id": "a", "cwd": ""});
        for leaf in [bare, empty] {
            let d = detach(&leaf, "a", "a", "/r").unwrap();
            assert_eq!(text(&d.leaf), text(&json!({"type": "leaf", "id": "a", "cwd": "/r"})));
        }
    }

    #[test]
    fn only_a_terminal_the_tree_has_can_leave() {
        assert_eq!(detach(&row(), "pane-1", "pane-9", "/r"), None);
        let browser = json!({"type": "split", "id": "s", "direction": "row", "children": [
            {"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b", "browser": {"url": ""}}],
            "sizes": [0.5, 0.5]});
        assert_eq!(detach(&browser, "a", "b", "/r"), None);
        // `browser: null` is no browser pane.
        let plain = json!({"type": "leaf", "id": "a", "browser": null});
        assert!(detach(&plain, "a", "a", "/r").is_some());
    }
}
