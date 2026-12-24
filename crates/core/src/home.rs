//! The Home page's lists, search and keyboard (Electron's `src/shared/home-lists.ts`,
//! `home-nav.ts` and `recents.ts` at 1d9af70f). Two columns side by side, Workspaces and Recent
//! folders; a selection is a column and an index into what that column shows right now.

use crate::layout::Rect;
use crate::tree;
use crate::workspaces::{self, is_hidden};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Clipboard text for Home's search (`pasteIntoSearch`): one line, with whitespace around
/// line breaks collapsed and the ends trimmed. Spacing inside a line stays as it was.
pub fn pasted_query(text: &str) -> String {
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The workspaces Home lists, in their order. A hidden one is left out (#1228), except while it is
/// open in a tab, and a typed search goes over all of them: Home has no folding group, so the
/// search is how a hidden one is reached from here.
pub fn listed_workspaces<'a>(
    workspaces: &'a [Value],
    query: &str,
    is_open: impl Fn(&str) -> bool,
) -> Vec<&'a Value> {
    let searching = !query.trim().is_empty();
    let open = |w: &Value| w.get("id").and_then(Value::as_str).is_some_and(&is_open);
    workspaces.iter().filter(|w| searching || !is_hidden(w) || open(w)).collect()
}

/// What the Workspaces column says when it lists nothing. `total` counts hidden ones too: with
/// some, an empty resting list means all are hidden, and "No workspaces yet" would be untrue.
pub fn workspaces_empty_note(searching: bool, total: usize) -> &'static str {
    match (searching, total) {
        (true, _) => "No workspace matches.",
        (false, 0) => "No workspaces yet. Create one with \u{201c}New workspace\u{201d}.",
        (false, _) => "All hidden. Search finds them.",
    }
}

/// Two folder paths as the filesystem compares them: no trailing separator, and on Windows `\` and
/// `/` alike and case ignored.
pub fn same_path(a: &str, b: &str, windows: bool) -> bool {
    path_key(a, windows) == path_key(b, windows)
}

fn path_key(p: &str, windows: bool) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    if windows { trimmed.replace('/', "\\").to_lowercase() } else { trimmed.to_string() }
}

/// Whether folder `path` is `root` or inside it, compared as [`same_path`] does. An empty root
/// holds nothing.
pub fn inside(path: &str, root: &str, windows: bool) -> bool {
    let (path, root) = (path_key(path, windows), path_key(root, windows));
    let sep = if windows { '\\' } else { '/' };
    !root.is_empty()
        && (path == root || path.strip_prefix(&root).is_some_and(|rest| rest.starts_with(sep)))
}

/// A picked day's folders (#677) as the Recent folders column lists them: those inside no saved
/// workspace's folder (that workspace's row stands for them), the ones missing here last.
pub fn day_folders(
    folders: &[String],
    workspace_roots: &[&str],
    missing: &HashSet<String>,
    windows: bool,
) -> Vec<RecentFolder> {
    let rows = folders
        .iter()
        .filter(|f| !workspace_roots.iter().any(|r| inside(f, r, windows)))
        .map(|f| RecentFolder { path: f.clone(), missing: missing.contains(f) })
        .collect();
    missing_last(rows, |r| r.missing)
}

/// Missing entries last, each group in its order: a folder that lives only on another device can
/// be re-linked, but must not push the ones that open here out of view.
pub fn missing_last<T>(mut items: Vec<T>, is_missing: impl Fn(&T) -> bool) -> Vec<T> {
    items.sort_by_key(|i| is_missing(i));
    items
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFolder {
    pub path: String,
    /// Not on this device: dimmed, and last.
    pub missing: bool,
}

/// The Recent folders column: the recents without the home folder ("Empty terminal" opens there
/// already) and without every workspace's folder (a row in the other column already), the ones
/// missing here last. An empty `home` (not known yet) drops nothing.
pub fn recent_folders(
    recents: &[String],
    home: &str,
    workspace_roots: &[&str],
    missing: &HashSet<String>,
    windows: bool,
) -> Vec<RecentFolder> {
    let dup = |p: &str| {
        (!home.is_empty() && same_path(p, home, windows))
            || workspace_roots.iter().any(|r| same_path(p, r, windows))
    };
    let rows = recents
        .iter()
        .filter(|p| !dup(p))
        .map(|p| RecentFolder { path: p.clone(), missing: missing.contains(p) })
        .collect();
    missing_last(rows, |r| r.missing)
}

/// How long ago a workspace was opened: "5 min ago", "2 h ago", "3 days ago", "2 wk ago",
/// "4 mo ago", "2 yr ago". `None` for never (0) or a time in the future (a synced entry from a
/// device whose clock runs ahead): the row then shows no age.
pub fn age(at_ms: u64, now_ms: u64) -> Option<String> {
    if at_ms == 0 || at_ms > now_ms {
        return None;
    }
    let mins = (now_ms - at_ms) / 60_000;
    let (hours, days) = (mins / 60, mins / 60 / 24);
    Some(match () {
        _ if mins < 2 => "just now".into(),
        _ if mins < 60 => format!("{mins} min ago"),
        _ if hours < 24 => format!("{hours} h ago"),
        _ if days < 14 => format!("{days} day{} ago", if days == 1 { "" } else { "s" }),
        _ if days < 60 => format!("{} wk ago", days / 7),
        _ if days < 365 => format!("{} mo ago", days / 30),
        _ => format!("{} yr ago", days / 365),
    })
}

/// What Resume brings back, on its row: "3 tabs", and the Claude sessions it continues (#1224).
pub fn resume_hint(tabs: usize, sessions: usize) -> String {
    if tabs == 0 {
        return "previous tabs & folders".into();
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let tabs_text = format!("{tabs} tab{}", plural(tabs));
    match sessions {
        0 => tabs_text,
        n => format!("{tabs_text} · {n} Claude session{}", plural(n)),
    }
}

/// `config` with `path` at the front of its recents, once, at most `max` (Electron keeps 20).
pub fn add_recent(config: &Map<String, Value>, path: &str, max: usize) -> Map<String, Value> {
    let recents = config.get("recents").and_then(Value::as_array).map(Vec::as_slice);
    let others = recents.unwrap_or_default().iter().filter(|p| p.as_str() != Some(path));
    let list: Vec<Value> = std::iter::once(path.into()).chain(others.cloned()).take(max).collect();
    let mut next = config.clone();
    next.insert("recents".into(), Value::Array(list));
    next
}

/// A workspace's layout in words (`paneSummary`): "1 pane", "3 panes" from its tree, its grid as
/// "2×3" for an entry from before trees.
pub fn pane_summary(w: &Value) -> String {
    if w.get("tree").is_some_and(Value::is_object) {
        let n = workspaces::saved_panes(w);
        return format!("{n} pane{}", if n == 1 { "" } else { "s" });
    }
    let n = |key: &str| w["grid"][key].as_f64().unwrap_or(0.0);
    format!("{}\u{d7}{}", n("rows"), n("cols"))
}

/// One cell of a workspace's layout preview, in fractions of the preview (`layout-thumb.ts`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumb {
    pub rect: Rect,
    /// An SSH pane, drawn in the accent.
    pub ssh: bool,
}

/// The most cells a preview draws: an absurd grid stays a preview.
pub const THUMB_CELLS: usize = 24;

/// The preview of workspace `w`: its saved tree (normalized first, as every stored tree is), or
/// for an entry from before trees its `rows × cols` grid, row by row. Only `direction: "row"`
/// lays children side by side, as Electron's `thumbRects` reads a split.
pub fn thumb_rects(w: &Value) -> Vec<Thumb> {
    fn walk(node: &Value, area: Rect, out: &mut Vec<Thumb>) {
        if tree::is_leaf(node) {
            out.push(Thumb { rect: area, ssh: node.get("ssh").is_some() });
            return;
        }
        let row = node.get("direction").and_then(Value::as_str) == Some("row");
        let mut at = 0.0;
        for (child, part) in tree::children(node).iter().zip(tree::sizes(node)) {
            let part = part as f32;
            let rect = if row {
                Rect { x: area.x + at * area.w, w: part * area.w, ..area }
            } else {
                Rect { y: area.y + at * area.h, h: part * area.h, ..area }
            };
            walk(child, rect, out);
            at += part;
        }
    }
    let mut out = Vec::new();
    match w.get("tree").filter(|t| t.is_object()).and_then(tree::normalize_tree) {
        Some(tree) => walk(&tree, Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, &mut out),
        None => {
            // Capped: rows past it with no column would still be counted out one by one.
            let n =
                |key: &str| w["grid"][key].as_u64().unwrap_or(0).min(THUMB_CELLS as u64) as usize;
            let (rows, cols) = (n("rows"), n("cols"));
            let cell = |r: usize, c: usize| Thumb {
                rect: Rect {
                    x: c as f32 / cols as f32,
                    y: r as f32 / rows as f32,
                    w: 1.0 / cols as f32,
                    h: 1.0 / rows as f32,
                },
                ssh: false,
            };
            let cells = (0..rows).flat_map(|r| (0..cols).map(move |c| cell(r, c)));
            out.extend(cells.take(THUMB_CELLS));
        }
    }
    out.truncate(THUMB_CELLS);
    out
}

/// A row of a workspace's menu (Electron's `pinMenuItem` and `hideMenuItem`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuRow {
    Pin,
    Unpin,
    /// The pin, refused up front: Home holds no more (a sync merge can take it past the cap).
    PinFull,
    Hide,
    Show,
}

impl MenuRow {
    /// Pin is one row, ✓ while pinned (#582).
    pub fn label(self) -> &'static str {
        match self {
            MenuRow::Pin | MenuRow::Unpin | MenuRow::PinFull => "Pin to Home",
            MenuRow::Hide => "Hide",
            MenuRow::Show => "Show",
        }
    }
}

/// The Pin / Unpin row of workspace `id`, decided on `config`. A hidden one that still carries a
/// pin is not pinned (#1228), so it is offered the pin; pinning it shows it again.
pub fn pin_row(config: &Map<String, Value>, id: &str) -> MenuRow {
    if workspaces::find(config, id).is_some_and(workspaces::is_pinned) {
        MenuRow::Unpin
    } else if workspaces::can_pin(config, id, workspaces::MAX_PINNED) {
        MenuRow::Pin
    } else {
        MenuRow::PinFull
    }
}

/// Lowercase and one kind of separator, so `c:/users` finds `C:\Users`.
fn fold(s: &str) -> String {
    s.to_lowercase().replace('\\', "/")
}

/// Whether every whitespace-separated word of `query` occurs, ignoring case, in some field: `mani
/// src` finds a workspace named "Manifold" in `…\src`. A blank query matches everything.
pub fn matches_query(query: &str, fields: &[&str]) -> bool {
    let hay: Vec<String> = fields.iter().map(|f| fold(f)).collect();
    fold(query).split_whitespace().all(|t| hay.iter().any(|f| f.contains(t)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Workspaces,
    Folders,
}

impl Column {
    fn other(self) -> Column {
        match self {
            Column::Workspaces => Column::Folders,
            Column::Folders => Column::Workspaces,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub column: Column,
    pub index: usize,
}

/// How many rows each column shows now.
#[derive(Clone, Copy, Debug)]
pub struct Sizes {
    pub workspaces: usize,
    pub folders: usize,
}

impl Sizes {
    fn of(&self, c: Column) -> usize {
        match c {
            Column::Workspaces => self.workspaces,
            Column::Folders => self.folders,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
}

fn at(column: Column, index: usize, sizes: &Sizes) -> Selection {
    Selection { column, index: index.min(sizes.of(column).saturating_sub(1)) }
}

/// Where the selection starts: the first row of `prefer`, or of the other column when that is
/// empty; `None` when both are.
pub fn initial_selection(sizes: &Sizes, prefer: Column) -> Option<Selection> {
    [prefer, prefer.other()].into_iter().find(|&c| sizes.of(c) > 0).map(|c| at(c, 0, sizes))
}

/// A selection kept valid after the lists changed: the index clamped into its column, handed to
/// the other column at that index when its own emptied; `None` when nothing is left. `None` stays
/// `None`: nothing is selected behind the user's back.
pub fn reconcile(sel: Option<Selection>, sizes: &Sizes) -> Option<Selection> {
    let sel = sel?;
    [sel.column, sel.column.other()]
        .into_iter()
        .find(|&c| sizes.of(c) > 0)
        .map(|c| at(c, sel.index, sizes))
}

/// The selection after an arrow key. ↑/↓ move within the column and stop at its ends, ←/→ switch
/// column keeping the row as far as the other reaches, an empty column is never entered. With
/// nothing selected an arrow selects: → in Folders, the others in Workspaces.
pub fn move_selection(sel: Option<Selection>, key: NavKey, sizes: &Sizes) -> Option<Selection> {
    let Some(cur) = reconcile(sel, sizes) else {
        let prefer = if key == NavKey::Right { Column::Folders } else { Column::Workspaces };
        return initial_selection(sizes, prefer);
    };
    let target = match key {
        NavKey::Up => return Some(at(cur.column, cur.index.saturating_sub(1), sizes)),
        NavKey::Down => return Some(at(cur.column, cur.index + 1, sizes)),
        NavKey::Left => Column::Workspaces,
        NavKey::Right => Column::Folders,
    };
    if target == cur.column || sizes.of(target) == 0 {
        return Some(cur);
    }
    Some(at(target, cur.index, sizes))
}

/// Each column's rows as identities (a workspace id, a folder path), in display order.
pub struct ColumnKeys<'a> {
    pub workspaces: &'a [String],
    pub folders: &'a [String],
}

impl ColumnKeys<'_> {
    fn of(&self, c: Column) -> &[String] {
        match c {
            Column::Workspaces => self.workspaces,
            Column::Folders => self.folders,
        }
    }
}

/// The identity of the selected row.
pub fn selected_key<'a>(sel: Option<Selection>, keys: &ColumnKeys<'a>) -> Option<&'a str> {
    let sel = sel?;
    let column = match sel.column {
        Column::Workspaces => keys.workspaces,
        Column::Folders => keys.folders,
    };
    column.get(sel.index).map(String::as_str)
}

/// The selection kept on the same row across a re-render, by identity: the Workspaces column is
/// sorted by last opened, so a row removed above it or a peer opening another workspace shifts
/// every index, and Enter would open one the user never chose. `prev_key` is what
/// [`selected_key`] said before. Only when that row is gone does the position rule decide.
pub fn follow_selection(
    sel: Option<Selection>,
    prev_key: Option<&str>,
    keys: &ColumnKeys,
) -> Option<Selection> {
    let sel = sel?;
    let column = keys.of(sel.column);
    if let Some(index) = prev_key.and_then(|k| column.iter().position(|r| r == k)) {
        return Some(Selection { column: sel.column, index });
    }
    let sizes = Sizes { workspaces: keys.workspaces.len(), folders: keys.folders.len() };
    reconcile(Some(sel), &sizes)
}

/// Whether ←/→ in the search field move its caret rather than switch column: until the user has
/// navigated since they last typed.
pub fn arrow_owned_by_caret(key: NavKey, navigated: bool) -> bool {
    matches!(key, NavKey::Left | NavKey::Right) && !navigated
}

/// A key press as [`starts_typing`] reads it.
pub struct TypingKey<'a> {
    /// The key's text or name (`"a"`, `"@"`, `"Enter"`, `"Process"`, `"Dead"`).
    pub key: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    /// Inside an IME composition.
    pub composing: bool,
    /// AltGr, which Windows reports as Ctrl+Alt.
    pub alt_graph: bool,
}

/// Whether a key on the Home page starts typing, so focus moves into the search first: a printable
/// key without a chord modifier; AltGr (how a German keyboard types `@` and `\`); Option on macOS
/// (Option+L is `@` on a German Mac); an IME or dead key, whose composition must begin in the
/// search. Cmd always is a chord, and so is Ctrl without AltGr.
pub fn starts_typing(e: &TypingKey, mac: bool) -> bool {
    if e.meta {
        return false;
    }
    if e.composing || e.key == "Process" || e.key == "Dead" {
        return true;
    }
    if e.key.encode_utf16().count() != 1 {
        return false;
    }
    e.alt_graph || (!e.ctrl && (!e.alt || mac))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const W: Column = Column::Workspaces;
    const F: Column = Column::Folders;

    fn sizes(workspaces: usize, folders: usize) -> Sizes {
        Sizes { workspaces, folders }
    }

    fn sel(column: Column, index: usize) -> Option<Selection> {
        Some(Selection { column, index })
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_query_needs_every_word_in_some_field() {
        let m = matches_query;
        assert!(m("", &["x"]) && m("   \t", &["x"]) && m("", &[]));
        assert!(m("MANI", &["Manifold"]) && m("fold", &["MANIFOLD"]));
        assert!(!m("nope", &["Manifold"]));
        let ws = ["Manifold", "C:\\dev\\src"];
        assert!(m("src", &ws) && m("mani src", &ws) && !m("mani lib", &ws));
        assert!(!m("src", &["Manifold", "C:\\dev"]));
        assert!(m("dev/src", &["C:\\dev\\src"]) && m("dev\\src", &["/home/u/dev/src"]));
        assert!(m("  mani  ", &["Manifold"]));
    }

    #[test]
    fn filters_rows_by_their_two_fields_in_order() {
        let rows = [
            ("a", "Manifold", "C:\\Users\\l\\Manifold"),
            ("b", "Website", "C:\\sites\\x"),
            ("c", "Notes", "D:\\manifold-notes"),
        ];
        let ids = |q: &str| -> Vec<&str> {
            rows.iter().filter(|r| matches_query(q, &[r.1, r.2])).map(|r| r.0).collect()
        };
        assert_eq!(ids("manifold"), ["a", "c"]);
        assert_eq!(ids("sites"), ["b"]);
        assert_eq!(ids(""), ["a", "b", "c"]);
        assert!(ids("zzz").is_empty());
    }

    fn ws(id: &str, hidden: Value) -> Value {
        let mut w = json!({"id": id, "name": format!("Project {id}"), "path": format!("/s/{id}")});
        if !hidden.is_null() {
            w["hidden"] = hidden;
        }
        w
    }

    fn ids(rows: &[&Value]) -> Vec<String> {
        rows.iter().map(|w| w["id"].as_str().unwrap().to_string()).collect()
    }

    /// #1228: off the resting list, but an open one stays and a search finds them all.
    #[test]
    fn home_lists_hidden_workspaces_only_when_open_or_searched() {
        let (t, n) = (json!(true), json!(null));
        let list = [ws("a", n.clone()), ws("parked", t.clone()), ws("b", n), ws("o", t)];
        let none = |_: &str| false;
        assert_eq!(ids(&listed_workspaces(&list, "", none)), ["a", "b"]);
        assert_eq!(ids(&listed_workspaces(&list, "   ", none)), ["a", "b"]);
        let open = |id: &str| id == "o" || id == "b";
        assert_eq!(ids(&listed_workspaces(&list, "", open)), ["a", "b", "o"]);
        assert_eq!(ids(&listed_workspaces(&list, "parked", none)), ["a", "parked", "b", "o"]);
        let odd = [ws("x", json!("yes")), ws("y", json!(1)), ws("z", json!(false))];
        assert_eq!(ids(&listed_workspaces(&odd, "", none)), ["x", "y", "z"]);
    }

    #[test]
    fn the_empty_workspaces_column_says_why() {
        assert_eq!(workspaces_empty_note(true, 0), "No workspace matches.");
        assert_eq!(workspaces_empty_note(true, 3), "No workspace matches.");
        let none = "No workspaces yet. Create one with \u{201c}New workspace\u{201d}.";
        assert_eq!(workspaces_empty_note(false, 0), none);
        assert_eq!(workspaces_empty_note(false, 2), "All hidden. Search finds them.");
    }

    #[test]
    fn a_folder_is_inside_its_own_and_its_parents_folder_only() {
        assert!(inside("C:\\Code\\App\\.claude\\worktrees\\7-x", "c:/code/app/", true));
        assert!(inside("/code/app", "/code/app/", false));
        assert!(!inside("/code/app-site", "/code/app", false), "a name that starts alike");
        assert!(!inside("/code/App/src", "/code/app", false));
        assert!(!inside("/code/app", "", false), "a workspace without a folder");
        assert!(!inside("/code", "/code/app", false));
    }

    /// #677: a day's folders, less those a saved workspace stands for.
    #[test]
    fn a_days_folders_leave_out_the_workspaces_ones() {
        let folders: Vec<String> =
            ["/code/app/wt", "/gone", "/home/ann", "/notes"].map(String::from).to_vec();
        let missing = HashSet::from(["/gone".to_owned()]);
        let rows = day_folders(&folders, &["/code/app", ""], &missing, false);
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["/home/ann", "/notes", "/gone"]);
        assert!(rows[2].missing && !rows[0].missing);
    }

    #[test]
    fn same_path_follows_the_filesystem() {
        assert!(same_path("C:\\Users\\A\\proj", "c:/users/a/proj/", true));
        assert!(same_path("/Users/a/proj/", "/Users/a/proj", false));
        assert!(!same_path("/Users/a/Proj", "/Users/a/proj", false));
        assert!(!same_path("C:\\Users\\a", "C:\\Users\\a\\proj", true));
    }

    #[test]
    fn recent_folders_drop_home_and_workspace_folders() {
        let (home, roots) = ("C:\\Users\\me", ["C:\\Users\\me\\Manifold"]);
        let list = strings(&["C:\\Users\\me\\manifold\\", "c:\\users\\me", "C:\\Users\\me\\Down"]);
        let rows = recent_folders(&list, home, &roots, &HashSet::new(), true);
        assert_eq!(rows, [RecentFolder { path: "C:\\Users\\me\\Down".into(), missing: false }]);
        let unknown_home = recent_folders(&strings(&["C:\\x"]), "", &[], &HashSet::new(), true);
        assert_eq!(unknown_home.len(), 1);
    }

    #[test]
    fn recent_folders_missing_here_go_last() {
        let missing: HashSet<String> = ["/Users/elsewhere", "D:\\gone"].map(String::from).into();
        let list = strings(&["/Users/elsewhere", "C:\\me\\a", "D:\\gone", "C:\\me\\b"]);
        let rows = recent_folders(&list, "C:\\Users\\me", &[], &missing, true);
        let got: Vec<(&str, bool)> = rows.iter().map(|r| (r.path.as_str(), r.missing)).collect();
        let want = [
            ("C:\\me\\a", false),
            ("C:\\me\\b", false),
            ("/Users/elsewhere", true),
            ("D:\\gone", true),
        ];
        assert_eq!(got, want);
        let sorted = missing_last(vec!["a", "X1", "b", "X2", "c"], |s| s.starts_with('X'));
        assert_eq!(sorted, ["a", "b", "c", "X1", "X2"]);
    }

    #[test]
    fn ages_read_as_a_person_says_them() {
        const NOW: u64 = 1_800_000_000_000;
        const MIN: u64 = 60_000;
        const H: u64 = 60 * MIN;
        const D: u64 = 24 * H;
        let cases = [
            (30_000, "just now"),
            (5 * MIN, "5 min ago"),
            (2 * H, "2 h ago"),
            (D, "1 day ago"),
            (3 * D, "3 days ago"),
            (20 * D, "2 wk ago"),
            (130 * D, "4 mo ago"),
            (800 * D, "2 yr ago"),
        ];
        for (ago, want) in cases {
            assert_eq!(age(NOW - ago, NOW).as_deref(), Some(want), "{want}");
        }
        assert_eq!(age(0, NOW), None);
        assert_eq!(age(NOW + H, NOW), None);
    }

    #[test]
    fn the_resume_hint_counts_tabs_and_claude_sessions() {
        assert_eq!(resume_hint(1, 0), "1 tab");
        assert_eq!(resume_hint(3, 0), "3 tabs");
        assert_eq!(resume_hint(0, 2), "previous tabs & folders");
        assert_eq!(resume_hint(2, 1), "2 tabs · 1 Claude session");
        assert_eq!(resume_hint(1, 3), "1 tab · 3 Claude sessions");
    }

    #[test]
    fn add_recent_puts_a_folder_first_once_and_caps() {
        let config = json!({"recents": ["/a", "/b", "/c"], "x": 1});
        let Value::Object(c) = config else { unreachable!("an object literal") };
        assert_eq!(add_recent(&c, "/c", 20)["recents"], json!(["/c", "/a", "/b"]));
        assert_eq!(add_recent(&c, "/d", 3)["recents"], json!(["/d", "/a", "/b"]));
        assert_eq!(add_recent(&Map::new(), "/a", 20)["recents"], json!(["/a"]));
    }

    #[test]
    fn the_selection_starts_on_the_first_row_of_a_non_empty_column() {
        assert_eq!(initial_selection(&sizes(3, 2), W), sel(W, 0));
        assert_eq!(initial_selection(&sizes(0, 2), W), sel(F, 0));
        assert_eq!(initial_selection(&sizes(3, 2), F), sel(F, 0));
        assert_eq!(initial_selection(&sizes(3, 0), F), sel(W, 0));
        assert_eq!(initial_selection(&sizes(0, 0), W), None);
    }

    #[test]
    fn reconcile_keeps_a_selection_valid_and_never_invents_one() {
        assert_eq!(reconcile(sel(F, 1), &sizes(3, 2)), sel(F, 1));
        assert_eq!(reconcile(sel(W, 5), &sizes(3, 2)), sel(W, 2));
        assert_eq!(reconcile(sel(W, 4), &sizes(0, 2)), sel(F, 1));
        assert_eq!(reconcile(sel(F, 0), &sizes(3, 0)), sel(W, 0));
        assert_eq!(reconcile(sel(W, 0), &sizes(0, 0)), None);
        assert_eq!(reconcile(None, &sizes(3, 2)), None);
    }

    /// `move_selection` from `from` by `key` with `w` workspace and `f` folder rows.
    fn mv(from: Option<Selection>, key: NavKey, w: usize, f: usize) -> Option<Selection> {
        move_selection(from, key, &sizes(w, f))
    }

    #[test]
    fn arrows_move_within_and_across_columns() {
        use NavKey::{Down, Left, Right, Up};
        assert_eq!(mv(sel(W, 0), Down, 3, 2), sel(W, 1));
        assert_eq!(mv(sel(W, 2), Up, 3, 2), sel(W, 1));
        assert_eq!(mv(sel(W, 2), Down, 3, 2), sel(W, 2));
        assert_eq!(mv(sel(W, 0), Up, 3, 2), sel(W, 0));
        assert_eq!(mv(sel(W, 1), Right, 3, 2), sel(F, 1));
        assert_eq!(mv(sel(F, 1), Left, 3, 2), sel(W, 1));
        assert_eq!(mv(sel(W, 2), Right, 3, 2), sel(F, 1));
        assert_eq!(mv(sel(W, 2), Left, 3, 2), sel(W, 2));
        assert_eq!(mv(sel(F, 1), Right, 3, 2), sel(F, 1));
        assert_eq!(mv(sel(W, 1), Right, 3, 0), sel(W, 1));
        assert_eq!(mv(sel(F, 0), Left, 0, 2), sel(F, 0));
        assert_eq!(mv(None, Down, 3, 2), sel(W, 0));
        assert_eq!(mv(None, Left, 3, 2), sel(W, 0));
        assert_eq!(mv(None, Right, 3, 2), sel(F, 0));
        assert_eq!(mv(None, Down, 0, 2), sel(F, 0));
        assert_eq!(mv(None, Right, 3, 0), sel(W, 0));
        // A stale selection is reconciled before it moves.
        assert_eq!(mv(sel(W, 7), Up, 3, 2), sel(W, 1));
        assert_eq!(mv(sel(W, 0), Down, 0, 2), sel(F, 1));
    }

    #[test]
    fn never_an_index_out_of_range() {
        let keys = [NavKey::Up, NavKey::Down, NavKey::Left, NavKey::Right];
        for w in 0..=3 {
            for f in 0..=3 {
                for column in [W, F] {
                    for index in 0..=4 {
                        for key in keys {
                            match mv(sel(column, index), key, w, f) {
                                None => assert_eq!(w + f, 0),
                                Some(r) => assert!(r.index < sizes(w, f).of(r.column)),
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_re_render_keeps_the_selected_row_not_its_index() {
        let none: Vec<String> = Vec::new();
        let abc = strings(&["A", "B", "C"]);
        let (bc, dabc) = (strings(&["B", "C"]), strings(&["D", "A", "B", "C"]));
        let col = |workspaces: &[String]| -> Option<Selection> {
            let keys = ColumnKeys { workspaces, folders: &none };
            follow_selection(sel(W, 1), Some("B"), &keys)
        };
        let keys = ColumnKeys { workspaces: &abc, folders: &none };
        assert_eq!(selected_key(sel(W, 1), &keys), Some("B"));
        assert_eq!(selected_key(sel(W, 5), &keys), None);
        assert_eq!(selected_key(None, &keys), None);
        assert_eq!(col(&bc), sel(W, 0));
        assert_eq!(col(&dabc), sel(W, 2));
        assert_eq!(follow_selection(None, Some("A"), &keys), None);
    }

    #[test]
    fn a_vanished_row_falls_back_to_its_position() {
        let (ab, f, none) = (strings(&["A", "B"]), strings(&["/f"]), Vec::new());
        let follow = |workspaces: &[String], folders: &[String]| {
            follow_selection(sel(W, 2), Some("C"), &ColumnKeys { workspaces, folders })
        };
        assert_eq!(follow(&ab, &none), sel(W, 1));
        assert_eq!(follow(&none, &f), sel(F, 0));
        assert_eq!(follow(&none, &none), None);
        // The same text in the other column is not the row.
        let (y, x) = (strings(&["y"]), strings(&["x"]));
        let keys = ColumnKeys { workspaces: &y, folders: &x };
        assert_eq!(follow_selection(sel(W, 0), Some("x"), &keys), sel(W, 0));
    }

    #[test]
    fn arrows_belong_to_the_caret_until_the_user_navigates() {
        use NavKey::{Down, Left, Right, Up};
        assert!(arrow_owned_by_caret(Left, false) && arrow_owned_by_caret(Right, false));
        assert!(!arrow_owned_by_caret(Left, true) && !arrow_owned_by_caret(Right, true));
        assert!(!arrow_owned_by_caret(Up, false) && !arrow_owned_by_caret(Down, false));
    }

    fn key(key: &str) -> TypingKey<'_> {
        TypingKey { key, ctrl: false, alt: false, meta: false, composing: false, alt_graph: false }
    }

    /// AltGr: Windows reports it as Ctrl+Alt, with the AltGraph state.
    fn alt_gr(k: &str) -> TypingKey<'_> {
        TypingKey { ctrl: true, alt: true, alt_graph: true, ..key(k) }
    }

    #[test]
    fn the_first_printable_key_goes_into_the_search() {
        let types = |k: &TypingKey, mac: bool| starts_typing(k, mac);
        assert!(types(&key("a"), false) && types(&key("A"), false));
        assert!(!types(&key("Enter"), false) && !types(&key("ArrowDown"), false));
        assert!(types(&alt_gr("@"), false) && types(&alt_gr("\\"), false));
        assert!(!types(&TypingKey { ctrl: true, alt: true, ..key("q") }, false));
        assert!(!types(&TypingKey { ctrl: true, ..key("k") }, false));
        assert!(!types(&TypingKey { meta: true, ..key("k") }, true));
        assert!(!types(&TypingKey { meta: true, alt: true, ..key("@") }, true));
        assert!(types(&TypingKey { alt: true, ..key("@") }, true));
        assert!(!types(&TypingKey { alt: true, ..key("@") }, false));
        assert!(!types(&TypingKey { alt: true, ctrl: true, ..key("@") }, true));
        assert!(types(&key("Process"), false) && types(&key("Dead"), false));
        assert!(types(&TypingKey { composing: true, ..key("a") }, true));
    }

    fn cell(x: f32, y: f32, w: f32, h: f32, ssh: bool) -> Thumb {
        Thumb { rect: Rect { x, y, w, h }, ssh }
    }

    // `layout-thumb.test.ts`.
    #[test]
    fn a_preview_divides_the_square_by_the_saved_sizes() {
        let one = json!({"tree": {"type": "leaf", "id": "a"}});
        assert_eq!(thumb_rects(&one), [cell(0.0, 0.0, 1.0, 1.0, false)]);
        let row = json!({"tree": {"type": "split", "id": "s1", "direction": "row",
            "sizes": [0.25, 0.75], "children": [
                {"type": "leaf", "id": "a"},
                {"type": "leaf", "id": "b", "ssh": {"kind": "profile", "id": "p"}}]}});
        assert_eq!(
            thumb_rects(&row),
            [cell(0.0, 0.0, 0.25, 1.0, false), cell(0.25, 0.0, 0.75, 1.0, true)]
        );
        let nested = json!({"tree": {"type": "split", "id": "c", "direction": "column",
            "sizes": [0.5, 0.5], "children": [
                {"type": "split", "id": "r1", "direction": "row", "sizes": [0.5, 0.5],
                    "children": [{"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]},
                {"type": "leaf", "id": "d"}]}});
        let rects = thumb_rects(&nested);
        assert_eq!(rects[0], cell(0.0, 0.0, 0.5, 0.5, false));
        assert_eq!(rects[1], cell(0.5, 0.0, 0.5, 0.5, false));
        assert_eq!(rects[2], cell(0.0, 0.5, 1.0, 0.5, false));
        let area: f32 = rects.iter().map(|c| c.rect.w * c.rect.h).sum();
        assert!((area - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_preview_repairs_short_sizes_and_reads_a_legacy_ratio() {
        let short = json!({"tree": {"type": "split", "id": "s1", "direction": "row", "sizes": [1],
            "children": [{"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]}});
        let rects = thumb_rects(&short);
        assert_eq!(rects.len(), 2);
        assert!(rects.iter().all(|c| c.rect.x.is_finite() && c.rect.w.is_finite()));
        let ratio = json!({"tree": {"type": "split", "id": "s2", "direction": "row", "ratio": 0.3,
            "children": [{"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]}});
        let rects = thumb_rects(&ratio);
        assert!((rects[0].rect.w - 0.3).abs() < 1e-6 && (rects[1].rect.x - 0.3).abs() < 1e-6);
        assert!((rects[1].rect.w - 0.7).abs() < 1e-6);
    }

    #[test]
    fn an_entry_from_before_trees_previews_its_grid_capped() {
        let grid = json!({"grid": {"rows": 2, "cols": 3}});
        let rects = thumb_rects(&grid);
        assert_eq!(rects.len(), 6);
        assert_eq!(rects[0], cell(0.0, 0.0, 1.0 / 3.0, 0.5, false));
        assert_eq!(rects[5], cell(2.0 / 3.0, 0.5, 1.0 / 3.0, 0.5, false));
        let huge = json!({"grid": {"rows": 1000000, "cols": 1000000}});
        assert_eq!(thumb_rects(&huge).len(), THUMB_CELLS);
        assert!(thumb_rects(&json!({})).is_empty());
        // Rows without a column draw nothing, and at once (it counted out every row).
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(thumb_rects(&json!({"grid": {"rows": u64::MAX, "cols": 0}})));
        });
        let rects = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("still counting");
        assert!(rects.is_empty());
    }

    #[test]
    fn a_layout_in_words() {
        let one = json!({"tree": {"type": "leaf", "id": "a"}, "grid": {"rows": 1, "cols": 1}});
        assert_eq!(pane_summary(&one), "1 pane");
        let two = json!({"tree": {"type": "split", "id": "s", "children": [
            {"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]}});
        assert_eq!(pane_summary(&two), "2 panes");
        assert_eq!(pane_summary(&json!({"grid": {"rows": 2, "cols": 3}})), "2\u{d7}3");
    }

    fn entry(id: &str, pinned: bool, hidden: Value) -> Value {
        let mut w = json!({"id": id, "name": id.to_uppercase(), "lastOpenedAt": 1});
        if pinned {
            w["pinned"] = json!(true);
        }
        if !hidden.is_null() {
            w["hidden"] = hidden;
        }
        w
    }

    fn config_of(list: Vec<Value>) -> Map<String, Value> {
        json!({ "workspaces": list }).as_object().unwrap().clone()
    }

    // `workspace-actions.test.ts`: pinMenuItem.
    #[test]
    fn the_pin_row_offers_what_the_entry_allows() {
        let null = Value::Null;
        let pins = |n: usize| (0..n).map(|i| entry(&format!("p{i}"), true, Value::Null));
        assert_eq!(pin_row(&config_of(vec![entry("a", false, null.clone())]), "a"), MenuRow::Pin);
        assert_eq!(pin_row(&config_of(vec![entry("a", true, null.clone())]), "a"), MenuRow::Unpin);
        // The fifth pin is refused up front, also past the cap.
        for n in [4, 6] {
            let list = pins(n).chain([entry("a", false, null.clone())]).collect();
            assert_eq!(pin_row(&config_of(list), "a"), MenuRow::PinFull);
        }
        // Hidden wins: a pin nobody sees is offered again, and does not count against the cap.
        let stale = config_of(vec![entry("a", true, json!(true))]);
        assert_eq!(pin_row(&stale, "a"), MenuRow::Pin);
        let rest = [entry("x", true, json!(true)), entry("a", false, null)];
        assert_eq!(pin_row(&config_of(pins(3).chain(rest).collect()), "a"), MenuRow::Pin);
        let labels = [MenuRow::Pin, MenuRow::Unpin, MenuRow::PinFull].map(MenuRow::label);
        assert_eq!(labels, ["Pin to Home"; 3], "one row, ✓ while pinned");
    }
}

#[cfg(test)]
mod paste_tests {
    use super::pasted_query;

    #[test]
    fn paste_is_one_line_without_changing_spacing_inside_a_line() {
        assert_eq!(
            pasted_query("  first  word \r\n \tsecond\n\n third  "),
            "first  word second third"
        );
        assert_eq!(pasted_query("a\rb"), "a b");
        assert_eq!(pasted_query("  a\tb  c  "), "a\tb  c");
        assert_eq!(pasted_query("\n  \t\r\n"), "");
        assert_eq!(pasted_query("  Übung\n東京  "), "Übung 東京");
    }
}
