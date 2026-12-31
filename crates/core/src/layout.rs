//! The layout of panes: tabs, each holding an n-ary layout tree ([`crate::tree`], the very JSON a
//! workspace or `lastLayout` stores), UI-free and `cargo test`-able.
//!
//! The app names a pane by a [`PaneId`]; in the tree it is the leaf `pane-<id>`, the id the shell
//! sees in its environment. Split ids come from the same counter (`split-<n>`). Operations take the
//! focused pane as an explicit argument — focus lives in the app, not here.

use serde_json::{Map, Value, json};

use std::collections::HashSet;

use crate::folder_move::Moves;
use crate::pane_names::{clamp_pane_name, free_pane_name, is_first_name, name_note};
use crate::projects::Place;
use crate::sftp::visible_name;
use crate::shell::PaneLaunch;
use crate::tree::{self, Edge, Ids, Node};

pub use crate::tree::Direction as Dir;

/// A pane, named by an id the app hands out ([`Tabs::next_pane_id`]). Ids start at 1.
pub type PaneId = u64;

/// The leaf id of `pane` in a tree.
pub fn leaf_id(pane: PaneId) -> String {
    format!("pane-{pane}")
}

/// The pane a leaf id names: `pane-<n>` with `n` from 1; `None` for anything else.
pub fn pane_of(leaf: &str) -> Option<PaneId> {
    let digits = leaf.strip_prefix("pane-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&n| n > 0)
}

/// Every pane of `tree`, left to right, top to bottom.
pub fn panes(tree: &Node) -> Vec<PaneId> {
    tree::all_leaf_ids(tree).into_iter().filter_map(pane_of).collect()
}

pub fn contains(tree: &Node, pane: PaneId) -> bool {
    tree::find_leaf(tree, &leaf_id(pane)).is_some()
}

/// A rectangle in whatever units the caller passes (pixels, or 0..1 fractions).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// How a split lays its children out: stacked only for `column`. A split without a direction is a
/// plain row.
pub fn axis(split: &Node) -> Dir {
    if Dir::of(split) == Some(Dir::Column) { Dir::Column } else { Dir::Row }
}

/// Each child's share of a split, summing to 1: its sizes scaled, or even when one of them is
/// missing, not a number or not positive (the drawing and the focus moves both go by this).
pub fn shares(split: &Node) -> Vec<f64> {
    let n = tree::children(split).len();
    let sizes = tree::sizes(split);
    let total: f64 = sizes.iter().sum();
    let usable = sizes.len() == n && sizes.iter().all(|s| s.is_finite() && *s > 0.0);
    if usable && total.is_finite() && total > 0.0 {
        sizes.iter().map(|s| s / total).collect()
    } else {
        vec![1.0 / n as f64; n]
    }
}

/// The split with this id in `tree`.
pub fn find_split<'a>(tree: &'a Node, id: &str) -> Option<&'a Node> {
    if !tree::is_split(tree) {
        return None;
    }
    if tree::id_of(tree) == id {
        return Some(tree);
    }
    tree::children(tree).iter().find_map(|c| find_split(c, id))
}

/// Each pane's rectangle inside `area`, every split dividing its space by its [`shares`].
pub fn rects(tree: &Node, area: Rect) -> Vec<(PaneId, Rect)> {
    let leaves = leaves_in(tree, area).into_iter();
    leaves.filter_map(|(leaf, rect)| Some((pane_of(tree::id_of(leaf))?, rect))).collect()
}

/// The room (width, height) that `pane` of `tree` gets of `room`, `gap` lying between the children
/// of a split.
pub fn room_of(tree: &Node, pane: PaneId, room: (f32, f32), gap: f32) -> Option<(f32, f32)> {
    if tree::is_leaf(tree) {
        return (pane_of(tree::id_of(tree)) == Some(pane)).then_some(room);
    }
    let children = tree::children(tree);
    let gaps = gap * children.len().saturating_sub(1) as f32;
    let row = axis(tree) == Dir::Row;
    children.iter().zip(shares(tree)).find_map(|(child, share)| {
        let part = |whole: f32| (whole - gaps) * share as f32;
        let room = if row { (part(room.0), room.1) } else { (room.0, part(room.1)) };
        room_of(child, pane, room, gap)
    })
}

/// How many panes of `tree` stand side by side where they are the most.
pub fn across(tree: &Node) -> usize {
    let children = tree::children(tree).iter().map(across);
    match tree::is_leaf(tree) {
        true => 1,
        false if axis(tree) == Dir::Row => children.sum(),
        false => children.max().unwrap_or(1),
    }
}

/// [`rects`] of the leaves themselves, whatever their ids: a saved tree's too.
pub fn leaves_in(tree: &Node, area: Rect) -> Vec<(&Node, Rect)> {
    fn walk<'a>(node: &'a Node, area: Rect, out: &mut Vec<(&'a Node, Rect)>) {
        if tree::is_leaf(node) {
            return out.push((node, area));
        }
        let row = axis(node) == Dir::Row;
        let mut at = 0.0;
        for (child, part) in tree::children(node).iter().zip(shares(node)) {
            let part = part as f32;
            let rect = if row {
                Rect { x: area.x + area.w * at, w: area.w * part, ..area }
            } else {
                Rect { y: area.y + area.h * at, h: area.h * part, ..area }
            };
            at += part;
            walk(child, rect, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, area, &mut out);
    out
}

/// A direction to move pane focus in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

/// The pane next to `from` in direction `toward`: of the panes lying wholly on that side and
/// overlapping `from` across it, the nearest, and of those the one overlapping most.
pub fn neighbor(rects: &[(PaneId, Rect)], from: PaneId, toward: Toward) -> Option<PaneId> {
    const EPS: f32 = 0.001;
    let (_, f) = *rects.iter().find(|(id, _)| *id == from)?;
    let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| a1.min(b1) - a0.max(b0);
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|&(id, r)| {
            let (gap, across) = match toward {
                Toward::Left => (f.x - (r.x + r.w), overlap(f.y, f.y + f.h, r.y, r.y + r.h)),
                Toward::Right => (r.x - (f.x + f.w), overlap(f.y, f.y + f.h, r.y, r.y + r.h)),
                Toward::Up => (f.y - (r.y + r.h), overlap(f.x, f.x + f.w, r.x, r.x + r.w)),
                Toward::Down => (r.y - (f.y + f.h), overlap(f.x, f.x + f.w, r.x, r.x + r.w)),
            };
            (gap > -EPS && across > EPS).then_some((id, gap, across))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(id, _, _)| id)
}

/// The smallest share a divider drag leaves either of its two panes.
pub const MIN_SHARE: f64 = 0.05;

/// The least of the tab's width or height a split gives a pane (#1187): one that would get less
/// is refused, so no pane ends a sliver without a header or a usable terminal.
pub const MIN_SPLIT_SHARE: f64 = 1.0 / 12.0;

/// The two sizes beside a divider after dragging it by `delta` (a fraction of the split's flex
/// space, the room less its dividers), from `a` and `b` at the drag's start: their sum stays, so
/// the rest of the row does not move, and neither drops below [`MIN_SHARE`]. `None` when the pair
/// has no room to move (or a size is no number): the drag is a no-op.
pub fn drag_pair(a: f64, b: f64, delta: f64) -> Option<(f64, f64)> {
    let sum = a + b;
    if !(sum.is_finite() && delta.is_finite()) || sum < 2.0 * MIN_SHARE {
        return None;
    }
    let fa = (a + delta).clamp(MIN_SHARE, sum - MIN_SHARE);
    Some((fa, sum - fa))
}

/// The tree of `panes` (each with its picks) as an even grid: as many rows as columns or one
/// fewer, row by row; a last row that is not full stretches its panes, as `--panes 3` did before.
/// Every divider even.
pub fn grid(panes: &[(PaneId, PaneLaunch)], ids: &mut Ids) -> Node {
    let leaf_ids: Vec<String> = panes.iter().map(|(p, _)| leaf_id(*p)).collect();
    let leaf_ids: Vec<&str> = leaf_ids.iter().map(String::as_str).collect();
    let cells: Vec<Option<Map<String, Value>>> = panes
        .iter()
        .map(|(_, launch)| {
            let mut cell = launch.leaf_meta();
            if let Some(cwd) = cwd_of(launch) {
                cell.insert("cwd".into(), cwd.into());
            }
            Some(cell)
        })
        .collect();
    let cols = ((panes.len() as f64).sqrt().ceil() as usize).max(1);
    let rows = panes.len().div_ceil(cols).max(1);
    let mut next = || ids.next("split");
    if let Some(full) = tree::build_grid(rows, cols, &leaf_ids, &mut next, &cells) {
        return full;
    }
    // Not a full rectangle: a column of rows, the last one shorter.
    let rows: Vec<Node> = leaf_ids
        .chunks(cols)
        .zip(cells.chunks(cols))
        .map(|(row, cells)| {
            tree::build_grid(1, row.len(), row, &mut next, cells).unwrap_or(Value::Null)
        })
        .collect();
    let n = rows.len();
    json!({"type": "split", "id": next(), "direction": "column", "children": rows,
        "sizes": vec![1.0 / n as f64; n]})
}

/// A pane's folder as a leaf's `cwd`.
fn cwd_of(launch: &PaneLaunch) -> Option<String> {
    launch.cwd.as_ref().map(|p| p.to_string_lossy().into_owned())
}

/// One open tab: its title, its tree, and the workspace it shows, as the session records it.
pub use crate::session::Tab;

/// The fields a leaf takes along when it moves to another tab or window ([`tree::LEAF_META_FIELDS`]).
/// `skip_null` leaves out a field that is present but null.
fn carried_meta(leaf: &Node, skip_null: bool) -> Map<String, Value> {
    tree::LEAF_META_FIELDS
        .iter()
        .filter_map(|key| {
            let value = leaf.get(*key).filter(|v| !(skip_null && v.is_null()))?;
            Some(((*key).to_owned(), value.clone()))
        })
        .collect()
}

/// The number of a pane's leaf, by which an unnamed one is told from the others of the window.
const NUMBER: &str = "number";

pub fn number_of(leaf: &Node) -> Option<u64> {
    leaf.get(NUMBER)?.as_u64().filter(|&n| n > 0)
}

/// The pane whose agent started a leaf's one, which may be in another tab.
pub(crate) const STARTED_BY: &str = "startedBy";

pub fn starter_of(leaf: &Node) -> Option<PaneId> {
    pane_of(leaf.get(STARTED_BY)?.as_str()?)
}

/// The name somebody gave the pane of `leaf`: its user, its agent, its session's title, the server
/// it is on. `None` while it goes by what it is.
pub fn given_name(leaf: &Node) -> Option<&str> {
    leaf.get("name")?.as_str().filter(|n| !n.is_empty())
}

/// The leaf's note on who gave the name, while it is about the name the pane has.
fn note_of(leaf: &Node) -> Option<&Value> {
    let note = leaf.get("nameBy")?;
    (note.get("name")?.as_str()? == leaf.get("name")?.as_str()?).then_some(note)
}

/// Who named the pane of `leaf`: `"user"`, `"agent"` or `"title"` ([`Tabs::rename_by`]), or
/// `"server"` ([`Tabs::name_by_server`]). `None` without a note on its name: one from before #553, or
/// given by a rename that knows no note.
pub fn named_by(leaf: &Node) -> Option<&str> {
    note_of(leaf)?.get("by")?.as_str()
}

/// The conversation the name of a leaf is about, where that is known.
pub fn named_in(leaf: &Node) -> Option<&str> {
    note_of(leaf)?.get("sid")?.as_str()
}

/// Whether the name of `leaf` is the user's own: typed by them ([`Tabs::rename`]), or without a note
/// on it. Such a name is replaced only with their leave (#553).
pub fn user_named(leaf: &Node) -> bool {
    match named_by(leaf) {
        Some(by) => by == "user",
        None => given_name(leaf).is_some_and(|n| !is_first_name(n)),
    }
}

/// `tree` without what an older version kept in a leaf: the first names that nobody chose
/// ([`is_first_name`]), and a pane's colour.
fn without_old_fields(tree: &Node) -> Node {
    tree::map_leaves(tree, &|leaf| {
        leaf.shift_remove("color");
        let named = |note: &Value| note.get("name") == leaf.get("name");
        let first = leaf.get("name").and_then(Value::as_str).is_some_and(is_first_name);
        if first && !leaf.get("nameBy").is_some_and(named) {
            leaf.shift_remove("name");
            leaf.shift_remove("nameBy");
        }
    })
}

/// A plain tab (no workspace) with this title and tree.
fn plain_tab(title: String, tree: Node) -> Tab {
    Tab { title, tree, workspace_id: None, open_root: None, place: None }
}

/// How many closed tabs and panes Alt+T can bring back (`MAX_CLOSED_TABS`).
pub const MAX_CLOSED_TABS: usize = 50;

/// One open tab's identity for state that lives outside its layout tree (for example a pane in
/// its own window). Unlike an index it survives tab reordering. It is process-local and never
/// enters the session format. What the user closed has one too, while Alt+T can bring it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabKey(u64);

impl TabKey {
    /// The key as a number, for an id that stays while the tab is open.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// What the user closed, as Alt+T brings it back.
#[derive(Clone)]
pub struct Closed {
    key: TabKey,
    /// The tab as it was; of a pane that closed out of one, that pane alone in it.
    tab: Tab,
    /// Such a pane's tab, and that one's tree with the pane and right after it went.
    out_of: Option<(TabKey, Node, Node)>,
}

impl Closed {
    pub fn key(&self) -> TabKey {
        self.key
    }

    fn had(&self) -> (TabKey, Vec<PaneId>) {
        (self.key, panes(&self.tab.tree))
    }

    /// [`Tabs::move_folders`] in one that was taken out ([`Tabs::take_closed`]).
    pub fn move_folders(&mut self, moves: &Moves) {
        if let Some((_, was, rest)) = &mut self.out_of {
            moves.follow_tree(was);
            moves.follow_tree(rest);
        }
        tab_follows(&mut self.tab, moves);
    }
}

/// `tab` names the folders of `moves` as they are called after them.
fn tab_follows(tab: &mut Tab, moves: &Moves) {
    moves.follow_tree(&mut tab.tree);
    let place = tab.place.as_mut().map(|Place { project, folder, from }| {
        [Some(project), Some(folder), from.as_mut()].into_iter().flatten()
    });
    for folder in place.into_iter().flatten().chain(&mut tab.open_root) {
        *folder = moves.now(folder);
    }
}

fn find_leaf_of(tree: &Node, leaf: &Node) -> bool {
    tree::find_leaf(tree, tree::id_of(leaf)).is_some()
}

/// Whether trees `a` and `b` have the same panes in the same places, whatever is noted of each.
fn same_shape(a: &Node, b: &Node) -> bool {
    let (of_a, of_b) = (tree::children(a), tree::children(b));
    tree::id_of(a) == tree::id_of(b)
        && tree::is_leaf(a) == tree::is_leaf(b)
        && a.get("direction") == b.get("direction")
        && tree::sizes(a) == tree::sizes(b)
        && of_a.len() == of_b.len()
        && of_a.iter().zip(of_b).all(|(a, b)| same_shape(a, b))
}

/// The open tabs and which one is active. Pane focus is the app's; these ops take it explicitly.
#[derive(Clone)]
pub struct Tabs {
    tabs: Vec<Tab>,
    keys: Vec<TabKey>,
    next_key: u64,
    active: usize,
    ids: Ids,
    /// The tabs and panes closed last, newest at the end, for Alt+T. Session-only.
    closed: Vec<Closed>,
    /// The panes out in a window of their own ([`Tabs::detach_pane`]), each with the tab it comes
    /// back to: that tab stays open while one is out, also with no pane left in its tree. And its
    /// number, which stays its own.
    torn_off: Vec<(TabKey, PaneId, Option<u64>)>,
}

/// A new tab's title: its place among the tabs once it is open.
fn new_title(count: usize) -> String {
    format!("Tab {}", count + 1)
}

/// Whether `title` is one [`new_title`] gives: nobody named the tab. The tab keeps no note of who
/// titled it, so a title the user typed in that very form reads as a new one too.
pub fn is_new_title(title: &str) -> bool {
    title.strip_prefix("Tab ").is_some_and(|n| {
        !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
    })
}

impl Tabs {
    /// No tab: a start with nothing to come back to, whose window shows Home.
    pub fn empty() -> Tabs {
        Tabs {
            tabs: Vec::new(),
            keys: Vec::new(),
            next_key: 1,
            active: 0,
            ids: Ids::default(),
            closed: Vec::new(),
            torn_off: Vec::new(),
        }
    }

    /// One tab holding `panes` (ids the app already handed out, each with its picks) in an even
    /// grid; the counter goes on after them. `panes` must not be empty.
    pub fn new(panes: &[(PaneId, PaneLaunch)]) -> Tabs {
        let mut ids = Ids::default();
        let leaves: Vec<String> = panes.iter().map(|(p, _)| leaf_id(*p)).collect();
        ids.seed(leaves.iter().map(String::as_str));
        let tree = grid(panes, &mut ids);
        let tab = plain_tab(new_title(0), tree);
        let mut tabs = Tabs {
            tabs: vec![tab],
            keys: vec![TabKey(1)],
            next_key: 2,
            active: 0,
            ids,
            closed: Vec::new(),
            torn_off: Vec::new(),
        };
        tabs.number_new();
        tabs
    }

    /// Gives every pane without a number one no other pane of the window has, the smallest that is
    /// free: agents call an unnamed pane by it ([`crate::pane_names::handle`]), and it stays the
    /// pane's while it is there. Of two with one number (a tab that comes back) the later gets
    /// another.
    fn number_new(&mut self) {
        let mut used: HashSet<u64> = self.torn_off.iter().filter_map(|&(.., n)| n).collect();
        let mut without = Vec::new();
        for leaf in self.tabs.iter().flat_map(|t| tree::all_leaves(&t.tree)) {
            if number_of(leaf).is_none_or(|n| !used.insert(n)) {
                without.extend(pane_of(tree::id_of(leaf)));
            }
        }
        let mut free = (1..).filter(|n| !used.contains(n));
        for (pane, number) in without.into_iter().zip(&mut free) {
            self.set_meta(pane, Map::from_iter([(NUMBER.to_owned(), Value::from(number))]));
        }
    }

    /// Patches `pane`'s leaf, in whichever tab it is ([`tree::set_leaf_meta`]: `null` removes a
    /// field).
    fn set_meta(&mut self, pane: PaneId, patch: Map<String, Value>) {
        let Some(index) = self.tab_of(pane) else { return };
        let tab = &mut self.tabs[index];
        tab.tree = tree::set_leaf_meta(&tab.tree, &leaf_id(pane), &patch);
    }

    /// Renames `pane` to what the user typed, trimmed and cut ([`clamp_pane_name`]). A blank
    /// name changes nothing ([`Tabs::unname`] takes one away). True if the leaf changed. A new name
    /// is the user's from now on ([`Tabs::user_named`]); the one it had changes nothing.
    pub fn rename(&mut self, pane: PaneId, typed: &str) -> bool {
        self.rename_by(pane, typed, "user", None)
    }

    /// [`Tabs::rename`] by `by` (#553): `"user"`, `"agent"` or `"title"`, and `sid` the session
    /// it is about ([`name_note`]). The name the pane has already becomes an agent's or
    /// the title's too, unless it is the user's ([`Tabs::user_named`]).
    pub fn rename_by(&mut self, pane: PaneId, name: &str, by: &str, sid: Option<&str>) -> bool {
        let name = clamp_pane_name(name);
        if self.leaf(pane).is_none() || name.is_empty() {
            return false;
        }
        let note = name_note(by, &name, sid);
        if self.name_of(pane) == Some(name.as_str()) {
            // Only who gave it changes, and a name the user typed stays theirs. The user's rename
            // field commits when it loses focus too: left as it was, it claims nothing.
            let same = self.name_note_of(pane) == Some(&note);
            if same || by == "user" || self.user_named(pane) {
                return false;
            }
            self.set_meta(pane, Map::from_iter([("nameBy".to_owned(), note)]));
            return true;
        }
        let patch = [("nameBy".to_owned(), note), ("name".to_owned(), Value::from(name))];
        self.set_meta(pane, Map::from_iter(patch));
        true
    }

    /// What `pane` runs when it opens from now on (`None`: what its tab does).
    pub fn set_start_command(&mut self, pane: PaneId, command: Option<&str>) {
        let command = command.map_or(Value::Null, Value::from);
        self.set_meta(pane, Map::from_iter([("startCommand".to_owned(), command)]));
    }

    /// Takes `pane`'s name away, whoever gave it: it goes by what it is. True if it had one.
    pub fn unname(&mut self, pane: PaneId) -> bool {
        let named = self.name_of(pane).is_some();
        if named {
            let gone = ["name", "nameBy"].map(|key| (key.to_owned(), Value::Null));
            self.set_meta(pane, Map::from_iter(gone));
        }
        named
    }

    /// Names `pane` after the server it runs on (`None`: on this computer) as long as nobody gave
    /// it a name: "Web server", and "Web server (2)" while another pane has that ("Web server 2"
    /// could be another server's). A name from a server goes once the pane runs elsewhere, so none
    /// says a server it is not on. True if the leaf changed.
    pub fn name_by_server(&mut self, pane: PaneId, server: Option<&str>) -> bool {
        let given = self.named_by(pane) == Some("server");
        let nobodys = self.named_by(pane).is_none() && !self.user_named(pane);
        let server = server.map(|name| clamp_pane_name(&visible_name(name)));
        match server.filter(|name| !name.is_empty()) {
            Some(server) if given || nobodys => {
                let others = self.tabs.iter().flat_map(|t| panes(&t.tree)).filter(|&p| p != pane);
                let used: HashSet<&str> = others.filter_map(|p| self.name_of(p)).collect();
                let name = free_pane_name(&server, |name| used.contains(name));
                self.rename_by(pane, &name, "server", None)
            }
            None if given => self.unname(pane),
            _ => false,
        }
    }

    /// The leaf's note on who named `pane` ([`note_of`]).
    fn name_note_of(&self, pane: PaneId) -> Option<&Value> {
        note_of(self.leaf(pane)?)
    }

    /// Who named `pane` ([`named_by`]).
    pub fn named_by(&self, pane: PaneId) -> Option<&str> {
        named_by(self.leaf(pane)?)
    }

    /// The session `pane`'s name is about, where that is known.
    pub fn named_in(&self, pane: PaneId) -> Option<&str> {
        named_in(self.leaf(pane)?)
    }

    /// Whether `pane`'s name is the user's own ([`user_named`]).
    pub fn user_named(&self, pane: PaneId) -> bool {
        self.leaf(pane).is_some_and(user_named)
    }

    /// Renames tab `index` to what the user typed, trimmed (`renameTab`); a blank title changes
    /// nothing. True if the title changed.
    pub fn rename_tab(&mut self, index: usize, typed: &str) -> bool {
        let title = typed.trim();
        match self.tabs.get_mut(index) {
            Some(tab) if !title.is_empty() && tab.title != title => {
                tab.title = title.to_owned();
                true
            }
            _ => false,
        }
    }

    /// Takes tab `index`'s title away: it goes by its panes ([`Tabs::given_title`]). A saved one keeps
    /// it, which is the name of its entry.
    pub fn untitle(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get_mut(index).filter(|tab| tab.workspace_id.is_none()) {
            tab.title = new_title(index);
        }
    }

    /// Moves `pane` to the Claude account `account` (a `claudeAccounts` id), or to System.
    pub fn set_account(&mut self, pane: PaneId, account: Option<&str>) {
        let value = account.map_or(Value::Null, Value::from);
        self.set_meta(pane, Map::from_iter([("accountId".to_owned(), value)]));
    }

    /// Gives `pane` a zoom of its own (`fontSize`, in px), or back to the global size.
    pub fn set_font_size(&mut self, pane: PaneId, size: Option<f32>) {
        let value = size.map_or(Value::Null, |s| Value::from(f64::from(s)));
        self.set_meta(pane, Map::from_iter([("fontSize".to_owned(), value)]));
    }

    /// Every open tab's panes back to the global size. A tab whose panes are all out in windows of
    /// their own has no tree to clear.
    pub fn clear_font_sizes(&mut self) {
        for tab in self.tabs.iter_mut().filter(|t| !t.tree.is_null()) {
            tab.tree = tree::clear_all_font_sizes(&tab.tree);
        }
    }

    /// Shows the agent in `pane` as a chat, or in its terminal.
    pub fn set_chat(&mut self, pane: PaneId, chat: bool) {
        let value = if chat { Value::Bool(true) } else { Value::Null };
        self.set_meta(pane, Map::from_iter([("chat".to_owned(), value)]));
    }

    /// Gives `pane` a shell of its own (a `ShellKind` id), or back to the default.
    pub fn set_shell(&mut self, pane: PaneId, shell: Option<&str>) {
        let value = shell.map_or(Value::Null, Value::from);
        self.set_meta(pane, Map::from_iter([("shell".to_owned(), value)]));
    }

    /// Points `pane` at the SSH target of `launch` with its tmux session id and its folder there,
    /// or back to local (all gone).
    pub fn set_ssh(&mut self, pane: PaneId, launch: &PaneLaunch) {
        let text = |v: &Option<String>| v.as_deref().map_or(Value::Null, Value::from);
        self.set_meta(
            pane,
            Map::from_iter([
                ("ssh".to_owned(), launch.ssh.clone().unwrap_or(Value::Null)),
                ("sshSession".to_owned(), text(&launch.ssh_session)),
                ("sshFolder".to_owned(), text(&launch.ssh_folder)),
            ]),
        );
    }

    /// Stores browser pane `pane`'s state (`leaf.browser`, [`crate::browser_pane::LeafState`]).
    pub fn set_browser(&mut self, pane: PaneId, state: Value) {
        self.set_meta(pane, Map::from_iter([("browser".to_owned(), state)]));
    }

    /// Makes `pane` show `block` (#940, [`crate::window_layout::pane_block`]).
    pub fn set_block(&mut self, pane: PaneId, block: crate::window_layout::Block) {
        self.set_meta(pane, block.leaf_fields());
    }

    /// Gives ssh pane `pane` its tmux session id, once: it is appended to the leaf, after its name.
    pub fn set_ssh_session(&mut self, pane: PaneId, session: &str) {
        self.set_meta(pane, Map::from_iter([("sshSession".to_owned(), Value::from(session))]));
    }

    /// Runs `edit` (a setter such as [`Tabs::set_account`]) on `leaf`, a pane's leaf that sits in
    /// no tab (one torn off into its own window keeps it there): in a tab that holds only it.
    /// Returns the leaf as the setter left it.
    pub fn edit_lone(leaf: &Node, edit: impl FnOnce(&mut Tabs)) -> Node {
        let mut lone = Tabs {
            tabs: vec![plain_tab(String::new(), leaf.clone())],
            keys: vec![TabKey(1)],
            next_key: 2,
            active: 0,
            ids: Ids::default(),
            closed: Vec::new(),
            torn_off: Vec::new(),
        };
        edit(&mut lone);
        lone.tabs.swap_remove(0).tree
    }

    /// The name somebody gave `pane`; `None` without one.
    pub fn name_of(&self, pane: PaneId) -> Option<&str> {
        given_name(self.leaf(pane)?)
    }

    /// The tabs of a saved session ([`crate::session::restore`]), `active` selected. A leaf this
    /// app cannot name (no `pane-<n>` id, or one seen before) gets a fresh id; the counter goes on
    /// after every id kept. `None` without a tab.
    pub fn from_session(tabs: Vec<Tab>, active: usize) -> Option<Tabs> {
        if tabs.is_empty() {
            return None;
        }
        let mut out = Tabs::empty();
        for tab in &tabs {
            out.ids.seed(tree::all_node_ids(&tab.tree));
        }
        for tab in tabs {
            let tree = out.adopt(&tab.tree);
            out.tabs.push(Tab { tree, ..tab });
            let key = out.new_key();
            out.keys.push(key);
        }
        out.active = active.min(out.tabs.len() - 1);
        out.number_new();
        Some(out)
    }

    /// The open tabs as the session records them, for [`crate::session::snapshot`].
    pub fn session_tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// A fresh pane id, from the counter the split ids come from too.
    pub fn next_pane_id(&mut self) -> PaneId {
        // The counter only grows and every id it makes is `pane-<n>` with n ≥ 1.
        pane_of(&self.ids.next("pane")).unwrap_or(PaneId::MAX)
    }

    /// Moves the counter past the panes `keys` name (#807): the kept terminals no tab shows,
    /// keyed `pane-<n>` or `pane-<n>@<pid>`, whose shells still go by that id, so no new pane is
    /// given it.
    pub fn reserve_ids<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        self.ids.seed(keys.into_iter().map(|k| k.split_once('@').map_or(k, |(leaf, _)| leaf)));
    }

    /// The pane id kept terminal `key` (`pane-<n>` or `pane-<n>@<pid>`) had, when no open pane
    /// has it (#807): reopened under it, its shell's variable stays true. Else a fresh
    /// one.
    pub fn id_for_kept(&mut self, key: &str) -> PaneId {
        let leaf = key.split_once('@').map_or(key, |(leaf, _)| leaf);
        let open = |p: PaneId| {
            self.tabs.iter().any(|t| panes(&t.tree).contains(&p))
                || self.torn_off.iter().any(|&(_, q, _)| q == p)
        };
        // An id past the counter's is none it gave.
        const MAX_SAFE: PaneId = (1 << 53) - 1;
        match pane_of(leaf) {
            Some(p) if p <= MAX_SAFE && leaf_id(p) == leaf && !open(p) => {
                self.ids.seed([leaf]);
                p
            }
            _ => self.next_pane_id(),
        }
    }

    /// Tab `index`'s title; empty out of range.
    pub fn title(&self, index: usize) -> &str {
        self.tabs.get(index).map_or("", |t| t.title.as_str())
    }

    /// The title of tab `index` where somebody gave it one: the user's, or the saved workspace's it
    /// shows. `None` for one that still has the title a new tab gets ([`is_new_title`]): that is
    /// named as its first pane is, so one thing has one name wherever it shows (#976).
    pub fn given_title(&self, index: usize) -> Option<&str> {
        let tab = self.tabs.get(index)?;
        (tab.workspace_id.is_some() || !is_new_title(&tab.title)).then_some(&*tab.title)
    }

    pub fn count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The active tab's tree; with no tab open (Home shows) an empty one, which holds no pane and
    /// no split, so every op on the active tab finds nothing to change.
    pub fn active(&self) -> &Node {
        static NONE: Node = Node::Null;
        self.tabs.get(self.active).map_or(&NONE, |t| &t.tree)
    }

    fn active_tree_mut(&mut self) -> &mut Node {
        &mut self.tabs[self.active].tree
    }

    /// Opens a new tab holding one pane with these picks and makes it active.
    pub fn open_tab(&mut self, pane: PaneId, launch: &PaneLaunch) {
        let leaf = tree::create_leaf(&leaf_id(pane), cwd_of(launch).as_deref());
        let leaf = tree::set_leaf_meta(&leaf, &leaf_id(pane), &launch.leaf_meta());
        self.open_tab_as(plain_tab(new_title(self.tabs.len()), leaf));
    }

    /// [`Tabs::open_tab`], but the active tab stays the one it was, unless there was none. The new
    /// one's index.
    pub fn add_tab(&mut self, pane: PaneId, launch: &PaneLaunch) -> usize {
        let shown = (!self.tabs.is_empty()).then_some(self.active);
        self.open_tab(pane, launch);
        let index = self.active;
        self.active = shown.unwrap_or(index);
        index
    }

    /// `pane` starts in `folder` when it is opened again. What runs in it stays where it is.
    pub fn set_folder(&mut self, pane: PaneId, folder: &str) {
        self.set_field(pane, "cwd", Some(folder.into()));
    }

    /// The agent in pane `by` started `pane` ([`starter_of`]); `None`: that one is no more.
    pub fn set_starter(&mut self, pane: PaneId, by: Option<PaneId>) {
        self.set_field(pane, STARTED_BY, by.map(|by| leaf_id(by).into()));
    }

    fn set_field(&mut self, pane: PaneId, key: &str, value: Option<Value>) {
        let Some(index) = self.tab_of(pane) else { return };
        let id = leaf_id(pane);
        let tab = &mut self.tabs[index];
        tab.tree = tree::map_leaves(&tab.tree, &|leaf| {
            if leaf.get("id").and_then(Value::as_str) != Some(&id) {
                return;
            }
            match &value {
                Some(value) => _ = leaf.insert(key.into(), value.clone()),
                None => _ = leaf.shift_remove(key),
            }
        });
    }

    /// Fills the active tab after its last pane was detached. False when it is not empty.
    pub fn fill_active(&mut self, pane: PaneId, launch: &PaneLaunch) -> bool {
        if self.tabs.get(self.active).is_none_or(|tab| !panes(&tab.tree).is_empty()) {
            return false;
        }
        let leaf = tree::create_leaf(&leaf_id(pane), cwd_of(launch).as_deref());
        self.tabs[self.active].tree =
            tree::set_leaf_meta(&leaf, &leaf_id(pane), &launch.leaf_meta());
        self.number_new();
        true
    }

    /// Opens `tab` as a new tab and makes it active.
    fn open_tab_as(&mut self, tab: Tab) {
        let key = self.new_key();
        self.tabs.push(tab);
        self.keys.push(key);
        self.active = self.tabs.len() - 1;
        self.number_new();
    }

    /// Swaps tab `index`'s tree for `tree` with fresh leaf ids, its panes now running under
    /// `open_root` (`rerootOpenTab`): the tab keeps its place, key, title and workspace. Returns the
    /// panes it had, for the app to end, and the new ones, for it to start.
    pub fn reroot_tab(
        &mut self,
        index: usize,
        tree: &Node,
        open_root: &str,
    ) -> Option<(Vec<PaneId>, Vec<PaneId>)> {
        let old = panes(&self.tabs.get(index)?.tree);
        // The old leaves are still in the tab, so every leaf of `tree` gets an id of its own.
        let fresh = self.adopt(tree);
        let new = panes(&fresh);
        let tab = &mut self.tabs[index];
        tab.tree = fresh;
        tab.open_root = Some(open_root.to_owned());
        self.number_new();
        Some((old, new))
    }

    /// Opens a saved layout (a workspace) as a new active tab, its leaves adopted as on a reopen,
    /// and returns its panes for the app to start.
    pub fn open_saved(&mut self, tab: Tab) -> Vec<PaneId> {
        let tree = self.adopt(&tab.tree);
        let panes = panes(&tree);
        self.open_tab_as(Tab { tree, ..tab });
        panes
    }

    /// Opens a `rows` x `cols` grid of new panes as a new active tab with `tab`'s title and
    /// workspace (a workspace saved without a tree, or a new one from the wizard), each cell with
    /// its picks ([`tree::build_grid`]), and returns its panes. Nothing for a size that is no grid.
    pub fn open_grid(
        &mut self,
        (rows, cols): (usize, usize),
        cells: &[Option<Map<String, Value>>],
        tab: Tab,
    ) -> Vec<PaneId> {
        let leaves: Vec<String> = (0..rows * cols).map(|_| self.ids.next("pane")).collect();
        let leaves: Vec<&str> = leaves.iter().map(String::as_str).collect();
        let ids = &mut self.ids;
        let Some(tree) = tree::build_grid(rows, cols, &leaves, &mut || ids.next("split"), cells)
        else {
            return Vec::new();
        };
        let tree = without_old_fields(&tree);
        let panes = panes(&tree);
        self.open_tab_as(Tab { tree, ..tab });
        panes
    }

    /// The open tab showing workspace `id`; a workspace lives in one tab only.
    pub fn tab_of_workspace(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.workspace_id.as_deref() == Some(id))
    }

    /// Tab `index` as the session records it.
    pub fn tab(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    /// The stable identity of the tab at `index`.
    pub fn tab_key(&self, index: usize) -> Option<TabKey> {
        self.keys.get(index).copied()
    }

    /// Where the open tab `key` is now, after any reorders and closes.
    pub fn index_of_key(&self, key: TabKey) -> Option<usize> {
        self.keys.iter().position(|&candidate| candidate == key)
    }

    /// Removes `key` only when its layout has no pane and none of its panes is out. Detached
    /// windows use this after their last pane is disposed; an empty tab is not a closed layout
    /// that Alt+T can reopen.
    pub fn remove_empty_tab(&mut self, key: TabKey) -> bool {
        if let Some(index) = self.index_of_key(key).filter(|&i| self.is_empty_tab(i)) {
            self.remove_tab(index);
        }
        !self.tabs.is_empty()
    }

    /// Whether tab `index` holds no pane, neither in its tree nor out in a window of its own.
    fn is_empty_tab(&self, index: usize) -> bool {
        let key = self.keys[index];
        let out = || self.torn_off.iter().any(|&(k, ..)| k == key);
        panes(&self.tabs[index].tree).is_empty() && !out()
    }

    /// `pane`, out in a window of its own, ended there without coming back to its tab.
    pub fn forget_torn_off(&mut self, pane: PaneId) {
        self.torn_off.retain(|&(_, p, _)| p != pane);
    }

    /// Takes `pane` out of tab `index`'s tree, as a close or a move does. A tab left with no pane
    /// goes, unless one of its panes is out in a window of its own: that one comes back to it.
    /// True when the tab went.
    fn take_out(&mut self, index: usize, pane: PaneId) -> bool {
        let rest = tree::close_leaf(&self.tabs[index].tree, &leaf_id(pane));
        self.tabs[index].tree = rest.unwrap_or(Value::Null);
        let gone = self.is_empty_tab(index);
        if gone {
            self.remove_tab(index);
        }
        gone
    }

    /// Links tab `index` to a workspace and the root its panes run under, or unlinks it (`None`).
    pub fn set_workspace(&mut self, index: usize, link: Option<(String, String)>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            (tab.workspace_id, tab.open_root) =
                link.map_or((None, None), |(id, root)| (Some(id), Some(root)));
        }
    }

    /// Which checkout tab `index` belongs to, as it was written down.
    pub fn place(&self, index: usize) -> Option<&Place> {
        self.tabs.get(index)?.place.as_ref()
    }

    /// Writes down which checkout tab `index` belongs to; `None` makes it a loose one.
    pub fn set_place(&mut self, index: usize, place: Option<Place>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.place = place;
        }
    }

    /// Tab `index` holds `tree` from now on: its own, with the panes of it that were out in windows
    /// of their own back in it.
    pub fn set_tree(&mut self, index: usize, tree: Node) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.tree = tree;
        }
    }

    /// The next tab of those `among` takes.
    pub fn next(&mut self, among: impl Fn(usize) -> bool) {
        self.step(1, among);
    }

    pub fn prev(&mut self, among: impl Fn(usize) -> bool) {
        self.step(self.tabs.len().saturating_sub(1), among);
    }

    /// Moves `by` tabs on, wrapping, to the first one that `among` takes. Nothing moves
    /// without one.
    fn step(&mut self, by: usize, among: impl Fn(usize) -> bool) {
        let n = self.tabs.len();
        let mut on = (1..=n).map(|i| (self.active + by * i) % n);
        let next = on.find(|&i| among(i));
        if let Some(next) = next {
            self.active = next;
        }
    }

    /// Every tab's tree, in tab order.
    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.tabs.iter().map(|t| &t.tree)
    }

    /// Makes tab `index` active; out of range changes nothing.
    pub fn select(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    /// Moves tab `from` to index `to`; the active tab stays active wherever it lands. Out of range
    /// changes nothing.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        let key = self.keys.remove(from);
        self.tabs.insert(to, tab);
        self.keys.insert(to, key);
        self.active = match self.active {
            a if a == from => to,
            a if from < a && a <= to => a - 1,
            a if to <= a && a < from => a + 1,
            a => a,
        };
    }

    /// The index of the tab holding `pane`.
    pub fn tab_of(&self, pane: PaneId) -> Option<usize> {
        self.tabs.iter().position(|t| contains(&t.tree, pane))
    }

    /// Takes `pane` out of its tab but keeps that tab open, including when this was its last pane.
    /// The returned key is how a detached window finds the same tab after reordering.
    pub fn detach_pane(
        &mut self,
        pane: PaneId,
        active: PaneId,
        root: &str,
    ) -> Option<(TabKey, crate::tearoff::Detached)> {
        let index = self.tab_of(pane)?;
        let key = self.keys[index];
        let number = self.leaf(pane).and_then(number_of);
        let detached =
            crate::tearoff::detach(&self.tabs[index].tree, &leaf_id(active), &leaf_id(pane), root)?;
        self.tabs[index].tree =
            detached.rest.as_ref().map_or(Value::Null, |(tree, _)| tree.clone());
        self.torn_off.push((key, pane, number));
        Some((key, detached))
    }

    /// Puts `leaf` back into its original open tab under the same pane id: a pane has process
    /// resources keyed by [`PaneId`] (Pulse, askpass and SSH state), which so stay attached to the
    /// live terminal.
    pub fn attach_pane(
        &mut self,
        key: TabKey,
        active: Option<PaneId>,
        leaf: &Node,
    ) -> Option<PaneId> {
        let id = pane_of(tree::id_of(leaf))?;
        // Back, or (with its tab gone) to be disposed: either way it is out no more.
        self.forget_torn_off(id);
        let index = self.index_of_key(key)?;
        if self.tabs.iter().any(|tab| contains(&tab.tree, id)) {
            return None;
        }
        let current = &self.tabs[index].tree;
        let beside = active
            .filter(|&pane| contains(current, pane))
            .or_else(|| panes(current).first().copied());
        let mut next = match beside {
            Some(pane) => tree::split_leaf(
                current,
                &leaf_id(pane),
                Dir::Row,
                &self.ids.next("split"),
                &leaf_id(id),
                leaf.get("cwd").and_then(Value::as_str),
            ),
            None => tree::create_leaf(&leaf_id(id), leaf.get("cwd").and_then(Value::as_str)),
        };
        let patch = carried_meta(leaf, false);
        next = tree::set_leaf_meta(&next, &leaf_id(id), &patch);
        self.tabs[index].tree = next;
        self.set_starter(id, starter_of(leaf));
        self.number_new();
        Some(id)
    }

    /// The one pane of tab `index`, which went by the tab's title, keeps that as its own name: the
    /// user's word for what is in it, before another pane comes beside it.
    fn keep_title(&mut self, index: usize) {
        let key = self.keys[index];
        let [pane] = panes(&self.tabs[index].tree)[..] else { return };
        if self.torn_off.iter().any(|&(tab, ..)| tab == key) {
            return;
        }
        if let Some(title) = self.given_title(index).map(str::to_owned) {
            self.rename_by(pane, &title, "user", None);
        }
    }

    /// Splits `target` in the active tab along `dir`, `new_pane` with these picks right after it (a
    /// flat sibling inside a split that runs that way, the row evening out). False (nothing
    /// changed) when the active tab has no `target`.
    pub fn split(
        &mut self,
        target: PaneId,
        dir: Dir,
        new_pane: PaneId,
        launch: &PaneLaunch,
    ) -> bool {
        let (target, new_leaf) = (leaf_id(target), leaf_id(new_pane));
        if tree::find_leaf(self.active(), &target).is_none() {
            return false;
        }
        let split_id = self.ids.next("split");
        let cwd = cwd_of(launch);
        let next =
            tree::split_leaf(self.active(), &target, dir, &split_id, &new_leaf, cwd.as_deref());
        // A pane too small to use: refused (#1187).
        if tree::leaf_share(&next, &new_leaf, dir).is_none_or(|share| share < MIN_SPLIT_SHARE) {
            return false;
        }
        self.keep_title(self.active);
        // Again, over the name it may have got.
        let next =
            tree::split_leaf(self.active(), &target, dir, &split_id, &new_leaf, cwd.as_deref());
        *self.active_tree_mut() = tree::set_leaf_meta(&next, &new_leaf, &launch.leaf_meta());
        self.number_new();
        true
    }

    /// [`Tabs::split`] in whichever tab holds `target`; the tab on screen stays the one it was.
    pub fn split_beside(
        &mut self,
        target: PaneId,
        dir: Dir,
        new_pane: PaneId,
        launch: &PaneLaunch,
    ) -> bool {
        let Some(index) = self.tab_of(target) else { return false };
        let shown = std::mem::replace(&mut self.active, index);
        let split = self.split(target, dir, new_pane, launch);
        self.active = shown;
        split
    }

    /// `pane`'s leaf, wherever it is.
    pub fn leaf(&self, pane: PaneId) -> Option<&Node> {
        let id = leaf_id(pane);
        self.tabs.iter().find_map(|t| tree::find_leaf(&t.tree, &id))
    }

    /// Closes `pane` in whichever tab holds it (a shell can exit in a background tab), dropping
    /// the tab if it was its last pane and none of its panes is out in a window of its own.
    /// Returns `true` while any tab remains, `false` once the last pane of the last tab is gone
    /// (Home shows). Alt+T does not know of it, unless it was told ([`Tabs::remember_pane`]).
    pub fn close_pane(&mut self, pane: PaneId) -> bool {
        if let Some(index) = self.tab_of(pane) {
            self.take_out(index, pane);
        }
        !self.tabs.is_empty()
    }

    /// Closes tab `index` and returns the panes it held; Alt+T can bring it back, unless its tree
    /// held none (its only pane was out in a window of its own): a tab of no pane is nothing to
    /// open again. Same `true`/`false` contract as [`Tabs::close_pane`] through [`Tabs::count`].
    pub fn close_tab(&mut self, index: usize) -> Vec<PaneId> {
        let Some(tab) = self.tabs.get(index) else { return Vec::new() };
        let panes = panes(&tab.tree);
        if !panes.is_empty() {
            self.remember(tab.clone(), None);
        }
        self.remove_tab(index);
        panes
    }

    /// The pane of `leaf` is about to close, in tab `key` or out of it in a window of its own:
    /// Alt+T brings it back where it was, or the whole tab when it is the last one there.
    pub fn remember_pane(&mut self, key: TabKey, leaf: &Node) {
        let Some(index) = self.index_of_key(key) else { return };
        let id = tree::id_of(leaf);
        let tab = &self.tabs[index];
        let rest = tree::close_leaf(&tab.tree, id).unwrap_or(Value::Null);
        let others = self.torn_off.iter().any(|&(k, p, _)| k == key && leaf_id(p) != id);
        let out_of = (!panes(&rest).is_empty() || others).then(|| (key, tab.tree.clone(), rest));
        let tab = match out_of {
            // Its own name is its pane's; the saved entry stays with the tab it left.
            Some(_) => Tab {
                tree: leaf.clone(),
                workspace_id: None,
                open_root: None,
                title: new_title(index),
                ..tab.clone()
            },
            None => Tab { tree: leaf.clone(), ..tab.clone() },
        };
        self.remember(tab, out_of);
    }

    fn remember(&mut self, tab: Tab, out_of: Option<(TabKey, Node, Node)>) {
        let key = self.new_key();
        self.closed.push(Closed { key, tab, out_of });
        if self.closed.len() > MAX_CLOSED_TABS {
            self.closed.remove(0);
        }
    }

    /// Whether Alt+T has something to bring back.
    pub fn has_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Whether what Alt+T brings back is a pane out of a tab; `None`: there is nothing.
    pub fn closed_a_pane(&self) -> Option<bool> {
        Some(self.closed.last()?.out_of.is_some())
    }

    /// What Alt+T brings back next, and the panes it had: [`Tabs::reopen`] opens them in this order.
    pub fn last_closed(&self) -> Option<(TabKey, Vec<PaneId>)> {
        self.closed.last().map(Closed::had)
    }

    /// [`Tabs::last_closed`] of the tabs that showed workspace `id`.
    pub fn closed_workspace(&self, id: &str) -> Option<(TabKey, Vec<PaneId>)> {
        let of_it = |closed: &&Closed| closed.tab.workspace_id.as_deref() == Some(id);
        self.closed.iter().rev().find(of_it).map(Closed::had)
    }

    /// Whether Alt+T can still bring back what was closed as `key`.
    pub fn is_closed(&self, key: TabKey) -> bool {
        self.closed.iter().any(|closed| closed.key == key)
    }

    /// Alt+T brings back nothing of the closed tabs `gone` takes: the folder they were in is no
    /// more. Those, in the order they closed, for the day it is there again.
    pub fn take_closed(&mut self, gone: impl Fn(&Tab) -> bool) -> Vec<Closed> {
        self.closed.extract_if(.., |closed| gone(&closed.tab)).collect()
    }

    /// `closed` ([`Self::take_closed`]) is what Alt+T brings back next.
    pub fn give_closed(&mut self, closed: Closed) {
        self.closed.push(closed);
    }

    /// The folders that have another name now have it in every tab, and in what Alt+T brings back.
    pub fn move_folders(&mut self, moves: &Moves) {
        self.move_folders_of(moves, |_| true);
    }

    /// [`Self::move_folders`] in those of the open tabs that `which` takes.
    pub fn move_folders_of(&mut self, moves: &Moves, which: impl Fn(&Tab) -> bool) {
        self.closed.iter_mut().for_each(|closed| closed.move_folders(moves));
        self.tabs.iter_mut().filter(|tab| which(tab)).for_each(|tab| tab_follows(tab, moves));
    }

    /// Opens the tab closed last again, active, with its title and layout (names, folders and sizes
    /// with it). Its shells are gone, so the app starts one for each pane returned. A pane id that
    /// is in use again by now gets a fresh one. A workspace lives in one tab: one that is open
    /// again by now (from the sidebar) is selected instead, with no pane to start. A pane comes
    /// back into its tab, in its old place while the others are as it left them; with that tab gone
    /// it gets one of its own.
    pub fn reopen(&mut self) -> Option<Vec<PaneId>> {
        let Closed { tab, out_of, .. } = self.closed.pop()?;
        let home = out_of.and_then(|(key, was, rest)| Some((self.index_of_key(key)?, was, rest)));
        if let Some((index, was, rest)) = home {
            return self.put_back(index, &tab.tree, &was, &rest).map(|pane| vec![pane]);
        }
        if let Some(open) = tab.workspace_id.as_deref().and_then(|id| self.tab_of_workspace(id)) {
            self.select(open);
            return Some(Vec::new());
        }
        let tree = self.adopt(&tab.tree);
        let panes = panes(&tree);
        self.open_tab_as(Tab { tree, ..tab });
        Some(panes)
    }

    /// Closed pane `leaf` back in tab `index`, which is selected: as in `was` while the tab still
    /// looks like `rest`, else beside its first pane.
    fn put_back(&mut self, index: usize, leaf: &Node, was: &Node, rest: &Node) -> Option<PaneId> {
        let adopted = self.adopt(leaf);
        let now = self.tabs[index].tree.clone();
        self.select(index);
        if tree::id_of(&adopted) == tree::id_of(leaf)
            && find_leaf_of(was, leaf)
            && same_shape(&now, rest)
        {
            // The others keep what was noted of them since.
            self.tabs[index].tree = tree::map_leaves(was, &|meta| {
                let id = meta.get("id").and_then(Value::as_str).unwrap_or_default();
                if let Some(now) = tree::find_leaf(&now, id).and_then(Value::as_object) {
                    meta.clone_from(now);
                }
            });
            self.number_new();
            return pane_of(tree::id_of(&adopted));
        }
        self.attach_pane(self.keys[index], None, &adopted)
    }

    /// Opens a new tab titled `title` holding a `rows` x `cols` grid of new panes, `cells` their
    /// picks as [`tree::build_grid`] takes them, and makes it active. Returns the new panes' ids in
    /// cell order, for their shells; `None`, with nothing opened, for a size that is no grid.
    pub fn open_grid_tab(
        &mut self,
        title: &str,
        rows: usize,
        cols: usize,
        cells: &[Option<Map<String, Value>>],
    ) -> Option<Vec<PaneId>> {
        let panes = self.open_grid((rows, cols), cells, plain_tab(title.to_owned(), Value::Null));
        (!panes.is_empty()).then_some(panes)
    }

    /// `tree` with every leaf this app can run: a leaf whose id is no `pane-<n>`, or one that is
    /// already open (in a tab or out in a window of its own, or twice in `tree`), gets a fresh
    /// id. The counter moves past the ids it keeps, so later ids never meet them. What older versions
    /// kept in a leaf goes ([`without_old_fields`]).
    fn adopt(&mut self, tree: &Node) -> Node {
        let tree = &without_old_fields(tree);
        let open = self.tabs.iter().flat_map(|t| panes(&t.tree));
        let mut taken: Vec<PaneId> = open.chain(self.torn_off.iter().map(|&(_, p, _)| p)).collect();
        self.ids.seed(tree::all_node_ids(tree));
        let ids = &mut self.ids;
        tree::remint_leaf_ids_where(tree, &mut |leaf| match pane_of(leaf) {
            // `pane-07` is no id a lookup (`pane-7`) finds.
            Some(p) if leaf_id(p) == leaf && !taken.contains(&p) => {
                taken.push(p);
                None
            }
            _ => Some(ids.next("pane")),
        })
    }

    fn remove_tab(&mut self, index: usize) {
        self.tabs.remove(index);
        let key = self.keys.remove(index);
        self.torn_off.retain(|&(k, ..)| k != key);
        // The active tab keeps being active when one before it goes.
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    fn new_key(&mut self) -> TabKey {
        let key = TabKey(self.next_key);
        self.next_key = self.next_key.saturating_add(1);
        key
    }

    /// Sets sizes `index` and `index + 1` of split `split_id` in the active tab (a divider drag).
    /// Nothing when that split has no child `index + 1` (any more).
    pub fn set_sizes(&mut self, split_id: &str, index: usize, a: f64, b: f64) {
        let fits = find_split(self.active(), split_id)
            .is_some_and(|split| tree::children(split).len() > index + 1);
        if !fits {
            return;
        }
        let next = tree::set_split_size_pair(self.active(), split_id, index, a, b);
        *self.active_tree_mut() = next;
    }

    /// Moves `source` to side `edge` of `target` in the active tab (a header dropped on a pane's
    /// edge band, `moveLeafToEdge`). False (nothing changed) unless both are there and differ.
    pub fn move_to_edge(&mut self, source: PaneId, target: PaneId, edge: Edge) -> bool {
        let tree = self.active();
        if source == target || !contains(tree, source) || !contains(tree, target) {
            return false;
        }
        let split_id = self.ids.next("split");
        let (source, target) = (leaf_id(source), leaf_id(target));
        let next = tree::move_leaf_to_edge(self.active(), &source, &target, edge, &split_id);
        *self.active_tree_mut() = next;
        true
    }

    /// Moves `pane` into tab `to`, beside `beside` there (a header dropped on a sidebar tab row).
    /// The pane leaves its tab as a close does it; a tab left empty goes (unless a pane of it is
    /// out in a window of its own), and Alt+T does not bring it back. In `to` it is split off
    /// `beside` to the right (`attachPane`), with what it carries: name, colour, account, SSH,
    /// command, shell, zoom. Tab `to` becomes the active one. False (nothing changed) for a pane in
    /// no tab, its own tab, a tab out of range or a `beside` not in `to`.
    pub fn move_pane(&mut self, pane: PaneId, to: usize, beside: PaneId) -> bool {
        let Some(from) = self.tab_of(pane) else { return false };
        if from == to || to >= self.tabs.len() || !contains(&self.tabs[to].tree, beside) {
            return false;
        }
        let id = leaf_id(pane);
        let Some(leaf) = tree::find_leaf(&self.tabs[from].tree, &id).cloned() else {
            return false;
        };
        let mut to = to;
        if self.take_out(from, pane) && from < to {
            to -= 1;
        }
        self.keep_title(to);
        let cwd = leaf.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty());
        let split_id = self.ids.next("split");
        let tree = &self.tabs[to].tree;
        let next = tree::split_leaf(tree, &leaf_id(beside), Dir::Row, &split_id, &id, cwd);
        // `setLeafMeta(…, {name, accountId, ssh, startCommand, shell, sshSession, fontSize})`: what the leaf does not carry is left out.
        let patch = carried_meta(&leaf, true);
        self.tabs[to].tree = tree::set_leaf_meta(&next, &id, &patch);
        self.set_starter(pane, starter_of(&leaf));
        self.select(to);
        true
    }

    /// Moves every pane of tab `from` into the tab of `target`, at side `edge` of it (a tab dropped on
    /// a pane), in the arrangement they had and each with what it carries. Tab `from` goes, unless a
    /// pane of it is out in a window of its own, and Alt+T does not bring it back; the other tab
    /// becomes the active one. The one pane of a tab with a title keeps that as its name. False
    /// (nothing changed) for a tab without panes, the target's own tab, a target in no tab, or where
    /// a pane would get too small ([`MIN_SPLIT_SHARE`]).
    pub fn join_tab(&mut self, from: usize, target: PaneId, edge: Edge) -> bool {
        let Some(to) = self.tab_of(target).filter(|&to| to != from) else { return false };
        if self.tabs.get(from).is_none_or(|tab| panes(&tab.tree).is_empty()) {
            return false;
        }
        let ids = &mut self.ids;
        // Fresh ids for its splits: a divider is found by them, within its tab.
        let joined = tree::remint_split_ids(&self.tabs[from].tree, &mut || ids.next("split"));
        let split_id = ids.next("split");
        let target = leaf_id(target);
        let joins =
            |into: &Node, tab: &Node| tree::join_at_edge(into, tab, &target, edge, &split_id);
        let (was_here, was_there) = (&self.tabs[to].tree, &joined);
        let next = joins(was_here, was_there);
        // Too small to use, and smaller than it was (a divider may have left one so).
        let sliver = |leaf: &str, along: Dir| {
            let now = tree::leaf_share(&next, leaf, along).unwrap_or(0.0);
            let was = tree::leaf_share(was_here, leaf, along)
                .or_else(|| tree::leaf_share(was_there, leaf, along));
            now < MIN_SPLIT_SHARE - 1e-9 && was.is_none_or(|was| now < was - 1e-9)
        };
        let leaves = tree::all_leaf_ids(&next);
        if leaves.iter().any(|leaf| sliver(leaf, Dir::Row) || sliver(leaf, Dir::Column)) {
            return false;
        }
        self.keep_title(from);
        self.keep_title(to);
        // Again, over the names they may have got.
        let mut joined = joined;
        for leaf in tree::all_leaves(&self.tabs[from].tree) {
            let named = Map::from_iter(
                ["name", "nameBy"]
                    .map(|k| (k.to_owned(), leaf.get(k).cloned().unwrap_or_default())),
            );
            joined = tree::set_leaf_meta(&joined, tree::id_of(leaf), &named);
        }
        self.tabs[to].tree =
            tree::join_at_edge(&self.tabs[to].tree, &joined, &target, edge, &split_id);
        let key = self.keys[to];
        self.tabs[from].tree = Value::Null;
        if self.is_empty_tab(from) {
            self.remove_tab(from);
        }
        self.number_new();
        if let Some(to) = self.index_of_key(key) {
            self.select(to);
        }
        true
    }

    /// Moves `pane` into a new tab of `place`, which becomes the active one (a header dropped on a
    /// checkout with nothing open, or on the free part of the tab strip). It leaves its tab as in
    /// [`Self::move_pane`] and stays as it is. False (nothing changed) for a pane in no tab.
    pub fn move_pane_to_new_tab(&mut self, pane: PaneId, place: Option<Place>) -> bool {
        let Some(from) = self.tab_of(pane) else { return false };
        let leaf = tree::find_leaf(&self.tabs[from].tree, &leaf_id(pane)).cloned();
        let Some(leaf) = leaf else { return false };
        self.take_out(from, pane);
        let tab = plain_tab(new_title(self.tabs.len()), leaf);
        self.open_tab_as(Tab { place, ..tab });
        true
    }

    /// Every divider of the active tab even again (Alt+G).
    pub fn even(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let next = tree::even_out(self.active());
        *self.active_tree_mut() = next;
    }

    /// Panes `a` and `b` of the active tab trade places, each with its name and folder. False
    /// (nothing changed) unless both are there and they differ.
    pub fn swap(&mut self, a: PaneId, b: PaneId) -> bool {
        let tree = self.active();
        if a == b || !contains(tree, a) || !contains(tree, b) {
            return false;
        }
        let next = tree::swap_leaves(tree, &leaf_id(a), &leaf_id(b));
        *self.active_tree_mut() = next;
        true
    }

    /// Turns the split `pane` sits in (side by side ↔ stacked). False when there is none.
    pub fn flip(&mut self, pane: PaneId) -> bool {
        let leaf = leaf_id(pane);
        if !tree::can_flip_split(self.active(), &leaf) {
            return false;
        }
        let next = tree::flip_split_at(self.active(), &leaf);
        *self.active_tree_mut() = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_place::ServerPlace;
    use serde_json::json;
    use std::path::PathBuf;

    fn none() -> PaneLaunch {
        PaneLaunch::default()
    }

    fn plain(panes: &[PaneId]) -> Vec<(PaneId, PaneLaunch)> {
        panes.iter().map(|&p| (p, none())).collect()
    }

    const AREA: Rect = Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// The gaps come off before the rest is shared out, at every level.
    #[test]
    fn a_pane_gets_its_share_of_what_the_gaps_leave() {
        let leaf = |id: &str| json!({"type": "leaf", "id": id});
        let column = json!({"type": "split", "id": "s2", "direction": "column",
            "sizes": [0.25, 0.75], "children": [leaf("pane-2"), leaf("pane-3")]});
        let tree = json!({"type": "split", "id": "s1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [leaf("pane-1"), column]});
        let room = |pane| room_of(&tree, pane, (108.0, 48.0), 8.0);
        assert_eq!(room(1), Some((50.0, 48.0)));
        assert_eq!(room(2), Some((50.0, 10.0)));
        assert_eq!(room(3), Some((50.0, 30.0)));
        assert_eq!(room(4), None);
    }

    /// #976: a plain tab has a title only once the user gave it one or it shows a saved workspace;
    /// until then it goes by its panes. The stored title stays.
    #[test]
    fn a_plain_tab_has_no_title_until_somebody_gives_it_one() {
        let mut tabs = Tabs::new(&plain(&[1]));
        assert_eq!((tabs.given_title(0), tabs.title(0)), (None, "Tab 1"));
        tabs.open_tab(3, &none());
        assert!(tabs.rename_tab(1, "Backend"));
        assert_eq!(tabs.given_title(1), Some("Backend"));
        tabs.untitle(1);
        assert_eq!(tabs.given_title(1), None);
        tabs.open_tab(4, &none());
        tabs.set_workspace(2, Some(("ws1".into(), "/w".into())));
        tabs.untitle(2);
        assert_eq!(tabs.given_title(2), Some("Tab 3"));
        assert_eq!(tabs.given_title(9), None);
    }

    #[test]
    fn a_new_tab_s_title_is_told_apart() {
        assert!(is_new_title("Tab 1") && is_new_title("Tab 12"));
        for other in ["Tab", "Tab ", "Tab 0", "Tab 01", "Tab 3a", "tab 3", "Tab -1", "Backend"] {
            assert!(!is_new_title(other), "{other}");
        }
    }

    #[test]
    fn a_grid_tab_opens_its_cells_as_new_panes() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let cell = |cwd: &str, name: &str| {
            Some(Map::from_iter([("cwd".into(), json!(cwd)), ("name".into(), json!(name))]))
        };
        let cells = [cell("/w/a", "mani/a"), cell("/w/b", "mani/b"), cell("/w/c", "mani/c")];
        let ids = tabs.open_grid_tab("fix · 3", 1, 3, &cells).unwrap();
        assert_eq!(ids.len(), 3);
        assert!(ids.iter().all(|id| *id > 1));
        assert_eq!((tabs.count(), tabs.active_index(), tabs.title(1)), (2, 1, "fix · 3"));
        assert_eq!(panes(tabs.active()), ids);
        assert_eq!(tabs.name_of(ids[1]), Some("mani/b"));
        assert_eq!(tabs.leaf(ids[2]).unwrap()["cwd"], "/w/c");
        // A size that is no grid opens nothing.
        assert_eq!(tabs.open_grid_tab("x", 0, 2, &cells), None);
        assert_eq!(tabs.count(), 2);
    }

    /// #807: a kept terminal no tab shows keeps its pane id: no new pane gets it, and it is
    /// reopened under it unless an open pane has it.
    #[test]
    fn a_kept_terminal_without_a_tab_keeps_its_pane_id() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.reserve_ids(["pane-9@4321", "pane-5", "weird@1"]);
        let fresh = tabs.next_pane_id();
        assert!(fresh > 9, "{fresh}");
        assert_eq!(tabs.id_for_kept("pane-9@4321"), 9);
        assert_eq!(tabs.id_for_kept("pane-5"), 5);
        // Taken by an open pane, or no id of ours: a fresh one.
        let other = tabs.id_for_kept("pane-2@77");
        assert!(other > fresh, "{other}");
        assert!(tabs.id_for_kept("pane-07@1") > other);
        // An old id far past the counter moves it on.
        assert_eq!(tabs.id_for_kept("pane-40@1"), 40);
        assert!(tabs.next_pane_id() > 40);
        // An id past the counter's is never taken over.
        let theirs = PaneId::MAX - 1;
        assert_ne!(tabs.id_for_kept(&format!("pane-{theirs}")), theirs);
        assert!(tabs.next_pane_id() < theirs, "the counter jumped to it");
    }

    /// #425: a pane's own zoom is its leaf's `fontSize`; a global zoom clears it in every tab.
    #[test]
    fn a_panes_zoom_is_its_leafs_font_size_until_a_global_zoom() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.open_tab(3, &none());
        tabs.set_font_size(1, Some(16.0));
        tabs.set_font_size(3, Some(9.0));
        assert_eq!(tabs.leaf(1).unwrap()["fontSize"], 16.0);
        tabs.set_font_size(1, None);
        assert!(tabs.leaf(1).unwrap().get("fontSize").is_none(), "a reset keeps none");
        tabs.set_font_size(2, Some(18.0));
        tabs.clear_font_sizes();
        assert!(tabs.iter().flat_map(tree::all_leaves).all(|l| l.get("fontSize").is_none()));
    }

    #[test]
    fn leaf_ids_are_the_pane_ids() {
        assert_eq!(leaf_id(12), "pane-12");
        assert_eq!(pane_of("pane-12"), Some(12));
        for odd in ["pane-", "pane-0", "pane-1x", "split-3", "placeholder", "pane--1", "pane-+1"] {
            assert_eq!(pane_of(odd), None, "{odd}");
        }
    }

    #[test]
    fn a_split_joins_a_row_flat_and_evens_it_out() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let two = tabs.next_pane_id();
        assert_eq!(two, 2);
        assert!(tabs.split(1, Dir::Row, two, &none()));
        let three = tabs.next_pane_id();
        // The split took an id from the same counter.
        assert_eq!(three, 4);
        assert!(tabs.split(1, Dir::Row, three, &none()));
        assert_eq!(panes(tabs.active()), [1, 4, 2]);
        // One flat row of three, not a split inside a split.
        assert_eq!(tree::children(tabs.active()).len(), 3);
        for (_, r) in rects(tabs.active(), AREA) {
            assert!(close(r.w, 100.0 / 3.0), "{r:?}");
        }
        assert!(!tabs.split(9, Dir::Row, 10, &none()));
    }

    #[test]
    fn rects_follow_the_sizes_of_every_split() {
        let tree = json!({"type": "split", "id": "split-1", "direction": "row", "sizes": [0.25, 0.75],
            "children": [{"type": "leaf", "id": "pane-1"},
                {"type": "split", "id": "split-2", "direction": "column", "sizes": [0.5, 0.5],
                 "children": [{"type": "leaf", "id": "pane-2"}, {"type": "leaf", "id": "pane-3"}]}]});
        let r = rects(&tree, AREA);
        assert_eq!(r[0], (1, Rect { x: 0.0, y: 0.0, w: 25.0, h: 100.0 }));
        assert_eq!(r[1], (2, Rect { x: 25.0, y: 0.0, w: 75.0, h: 50.0 }));
        assert_eq!(r[2], (3, Rect { x: 25.0, y: 50.0, w: 75.0, h: 50.0 }));
        assert_eq!(neighbor(&r, 1, Toward::Right), Some(2)); // a full tie goes to the first: the top
        assert_eq!(neighbor(&r, 3, Toward::Left), Some(1));
        assert_eq!(neighbor(&r, 2, Toward::Down), Some(3));
        assert_eq!(neighbor(&r, 3, Toward::Up), Some(2));
        assert_eq!(neighbor(&r, 1, Toward::Left), None);
        assert_eq!(neighbor(&r, 9, Toward::Up), None);
        assert_eq!(across(&tree), 2);
        assert_eq!(across(&tree::children(&tree)[1]), 1, "one above the other");
    }

    #[test]
    fn a_drag_moves_only_its_two_panes_and_keeps_them_apart() {
        assert_eq!(drag_pair(0.25, 0.25, 0.1), Some((0.35, 0.15000000000000002)));
        // Clamped at both ends: neither side goes below the minimum, the sum stays.
        assert_eq!(drag_pair(0.25, 0.25, 1.0), Some((0.45, 0.04999999999999999)));
        assert_eq!(drag_pair(0.25, 0.25, -1.0), Some((MIN_SHARE, 0.45)));
        // No room to move, or no number: nothing.
        assert_eq!(drag_pair(0.04, 0.04, 0.01), None);
        assert_eq!(drag_pair(f64::NAN, 0.5, 0.1), None);
        assert_eq!(drag_pair(0.5, 0.5, f64::INFINITY), None);

        let mut tabs = Tabs::new(&plain(&[1, 2, 3]));
        let tree = tabs.active().clone();
        let split = tree::id_of(&tree::children(&tree)[0]).to_owned();
        tabs.set_sizes(&split, 0, 0.75, 0.25);
        let r = rects(tabs.active(), AREA);
        assert!(close(r[0].1.w, 75.0) && close(r[1].1.w, 25.0), "{r:?}");
        // The pane below spans the width as before.
        assert!(close(r[2].1.w, 100.0), "{r:?}");
    }

    #[test]
    fn grid_makes_equal_cells() {
        let sizes = |n: u64| {
            let panes_in: Vec<u64> = (1..=n).collect();
            let tabs = Tabs::new(&plain(&panes_in));
            assert_eq!(panes(tabs.active()), panes_in);
            assert!(tree::normalize_tree(tabs.active()).as_ref() == Some(tabs.active()));
            rects(tabs.active(), Rect { x: 0.0, y: 0.0, w: 120.0, h: 60.0 })
        };
        assert_eq!(sizes(1), [(1, Rect { x: 0.0, y: 0.0, w: 120.0, h: 60.0 })]);
        for (_, r) in sizes(4) {
            assert!(close(r.w, 60.0) && close(r.h, 30.0), "{r:?}");
        }
        for (_, r) in sizes(16) {
            assert!(close(r.w, 30.0) && close(r.h, 15.0), "{r:?}");
        }
        // 3 → a full row of two, then one pane as wide as the window.
        let three = sizes(3);
        assert!(close(three[0].1.w, 60.0) && close(three[2].1.w, 120.0), "{three:?}");
        // 2 → one row, not a column of one row.
        assert_eq!(sizes(2).len(), 2);
        assert!(sizes(2).iter().all(|(_, r)| close(r.h, 60.0)));
    }

    /// #1187: WHEN a split would make a pane too small to use THEN it is refused.
    #[test]
    fn a_split_that_leaves_a_sliver_is_refused() {
        let mut tabs = Tabs::new(&plain(&[1]));
        // One row evens out: eleven fit, the twelfth would get less than a twelfth.
        for p in 2..=12 {
            assert!(tabs.split(1, Dir::Row, p, &none()), "pane {p} refused");
        }
        assert!(!tabs.split(1, Dir::Row, 13, &none()), "a sliver");
        assert_eq!(panes(tabs.active()).len(), 12);
        // Alternating splits halve the last pane each time, until it would be too small.
        let mut tabs = Tabs::new(&plain(&[1]));
        let mut made = 0;
        for p in 2..30 {
            let dir = if p % 2 == 0 { Dir::Row } else { Dir::Column };
            if tabs.split(p - 1, dir, p, &none()) {
                made += 1;
            } else {
                break;
            }
        }
        assert_eq!(made, 6, "1/2, 1/2, 1/4, 1/4, 1/8, 1/8 fit; 1/16 does not");
        let r = rects(tabs.active(), AREA);
        assert!(r.iter().all(|(_, r)| r.w >= AREA.w / 12.0 && r.h >= AREA.h / 12.0), "{r:?}");
    }

    #[test]
    fn even_resets_every_divider() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let p = tabs.next_pane_id();
        tabs.split(1, Dir::Row, p, &none());
        let q = tabs.next_pane_id();
        tabs.split(p, Dir::Column, q, &none());
        let id = tree::id_of(tabs.active()).to_owned();
        tabs.set_sizes(&id, 0, 0.9, 0.1);
        tabs.even();
        let r = rects(tabs.active(), AREA);
        assert!(r.iter().all(|(_, r)| close(r.w, 50.0)), "{r:?}");
    }

    #[test]
    fn swap_and_flip_change_only_the_active_tab() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        let before = rects(tabs.active(), AREA);
        assert!(tabs.swap(1, 2));
        assert_eq!(panes(tabs.active()), [2, 1]);
        assert_eq!(rects(tabs.active(), AREA)[0].1, before[0].1);
        assert!(!tabs.swap(1, 9));
        assert!(!tabs.swap(2, 2));
        assert!(tabs.flip(1));
        assert_eq!(Dir::of(tabs.active()), Some(Dir::Column));
        // A lone pane has no split to turn.
        tabs.open_tab(5, &PaneLaunch::default());
        assert!(!tabs.flip(5));
        assert!(!tabs.swap(1, 2));
    }

    #[test]
    fn tabs_open_cycle_and_close() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        assert_eq!(tabs.count(), 3);
        assert_eq!(tabs.active_index(), 2);
        tabs.next(|_| true);
        assert_eq!(tabs.active_index(), 0); // wraps
        tabs.prev(|_| true);
        assert_eq!(tabs.active_index(), 2); // wraps back
        tabs.split(3, Dir::Row, 4, &none());
        assert!(tabs.close_pane(4));
        assert!(tabs.close_pane(3));
        assert_eq!(tabs.count(), 2);
        // A tab that went with its last shell is not one to reopen.
        assert!(!tabs.has_closed());
    }

    /// A helper's own tab takes nothing from the one on screen, and says whose it is and where it
    /// starts again after a restart.
    #[test]
    fn an_added_tab_leaves_the_one_in_front() {
        let at = |cwd: &str| PaneLaunch { cwd: Some(cwd.into()), ..PaneLaunch::default() };
        let mut tabs = Tabs::new(&[(1, at("/w/shop"))]);
        tabs.open_tab(2, &at("/w/shop"));
        assert_eq!((tabs.add_tab(3, &at("/w/fix")), tabs.active_index()), (2, 1));
        tabs.set_starter(3, Some(2));
        tabs.set_folder(3, "/w/next");
        let saved = tabs.session_tabs();
        let (leaf, other) = (&saved[2].tree, &saved[1].tree);
        assert_eq!((leaf["cwd"].as_str(), starter_of(leaf)), (Some("/w/next"), Some(2)));
        assert_eq!((other["cwd"].as_str(), starter_of(other)), (Some("/w/shop"), None));
        tabs.set_starter(3, None);
        assert!(tabs.leaf(3).unwrap().get(STARTED_BY).is_none());
    }

    /// A helper stays its agent's in another tab, and out in a window of its own and back.
    #[test]
    fn a_helper_that_moves_keeps_who_started_it() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.split(1, Dir::Row, 2, &none());
        tabs.add_tab(3, &none());
        tabs.set_starter(2, Some(1));
        let (key, detached) = tabs.detach_pane(2, 2, "").unwrap();
        assert_eq!(starter_of(&detached.leaf), Some(1));
        tabs.attach_pane(key, None, &detached.leaf);
        assert_eq!(tabs.leaf(2).and_then(starter_of), Some(1), "back in its tab");
        assert!(tabs.move_pane(2, 1, 3));
        assert_eq!(tabs.leaf(2).and_then(starter_of), Some(1), "in the other tab");
        assert_eq!(tabs.leaf(3).and_then(starter_of), None);
    }

    /// The keys go through the tabs of one place; a tab keeps its place wherever it moves, and
    /// when it is closed and opened again.
    #[test]
    fn next_and_previous_tab_stay_in_the_place_and_a_tab_keeps_its_own() {
        let mut tabs = Tabs::new(&plain(&[1]));
        for pane in 2..=5 {
            tabs.open_tab(pane, &none());
        }
        let (shop, notes) = (Place::here("/shop", "/shop"), Place::here("/notes", "/notes"));
        for (index, place) in [(0, &shop), (1, &notes), (3, &shop), (4, &notes)] {
            tabs.set_place(index, Some(place.clone()));
        }
        fn step(tabs: &mut Tabs, place: &Place, go: fn(&mut Tabs, &dyn Fn(usize) -> bool)) {
            let in_place: Vec<bool> = (0..tabs.count())
                .map(|i| tabs.place(i).is_some_and(|p| p.same(place, false)))
                .collect();
            go(tabs, &|i| in_place[i]);
        }
        tabs.select(0);
        step(&mut tabs, &shop, |t, among| t.next(among));
        assert_eq!(tabs.active_index(), 3);
        step(&mut tabs, &shop, |t, among| t.next(among));
        assert_eq!(tabs.active_index(), 0);
        step(&mut tabs, &shop, |t, among| t.prev(among));
        assert_eq!(tabs.active_index(), 3);
        // The only tab of its place stays.
        tabs.next(|i| i == 3);
        assert_eq!(tabs.active_index(), 3);

        let at = |tabs: &Tabs, i: usize| tabs.place(i).map(|p| p.folder.clone());
        tabs.move_tab(3, 1);
        assert_eq!((at(&tabs, 1), at(&tabs, 3)), (Some("/shop".into()), None));
        tabs.close_tab(1);
        tabs.reopen().unwrap();
        assert_eq!(at(&tabs, tabs.active_index()), Some("/shop".into()));
        tabs.set_place(0, None);
        assert_eq!(at(&tabs, 0), None);
    }

    /// Home shows then, and the window's chords still reach the tabs: none may fall over.
    #[test]
    fn closing_every_pane_of_every_tab_leaves_no_tab_and_nothing_to_act_on() {
        let mut tabs = Tabs::new(&plain(&[1]));
        assert!(!tabs.close_pane(1));
        assert_eq!(tabs.count(), 0);
        tabs.next(|_| true);
        tabs.prev(|_| true);
        assert!(panes(tabs.active()).is_empty());
        assert!(!tabs.split(1, Dir::Row, 2, &none()));
        assert!(!tabs.swap(1, 2) && !tabs.flip(1));
        assert!(!tabs.move_to_edge(1, 2, Edge::Left));
        tabs.even();
        tabs.set_sizes("split-1", 0, 0.5, 0.5);
        assert_eq!(tabs.count(), 0);
        // A new tab after that is an ordinary first tab.
        tabs.open_tab(2, &none());
        assert_eq!((tabs.active_index(), panes(tabs.active())), (0, vec![2]));
    }

    #[test]
    fn a_pane_closes_in_a_background_tab_too() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.split(1, Dir::Row, 2, &none());
        tabs.open_tab(3, &none());
        assert!(tabs.close_pane(2));
        assert_eq!(panes(tabs.iter().next().unwrap()), [1]);
        // The split went with it: one leaf is the whole tree again.
        assert!(tree::is_leaf(tabs.iter().next().unwrap()));
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(tabs.close_tab(0), [1]);
        assert_eq!(panes(tabs.active()), [3]);
    }

    #[test]
    fn closing_a_tab_before_the_active_one_keeps_it_in_front() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert_eq!(tabs.close_tab(0), [1]);
        assert_eq!(panes(tabs.active()), [2]);

        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert!(tabs.close_pane(1));
        assert_eq!(panes(tabs.active()), [2]);
    }

    #[test]
    fn closing_the_active_last_tab_selects_the_one_before() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert_eq!(tabs.close_tab(1), [2]);
        assert_eq!(panes(tabs.active()), [3]);
        assert_eq!(tabs.close_tab(1), [3]);
        assert_eq!(panes(tabs.active()), [1]);
        assert_eq!(tabs.tab_of(1), Some(0));
        assert_eq!(tabs.tab_of(3), None);
        assert_eq!(tabs.close_tab(7), Vec::<PaneId>::new());
    }

    #[test]
    fn tabs_are_titled_by_their_place() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        assert_eq!((tabs.title(0), tabs.title(1), tabs.title(2)), ("Tab 1", "Tab 2", "Tab 3"));
        tabs.close_tab(0);
        assert_eq!((tabs.title(0), tabs.title(1)), ("Tab 2", "Tab 3"));
        tabs.open_tab(4, &none());
        assert_eq!(tabs.title(2), "Tab 3");
        assert_eq!(tabs.title(9), "");
    }

    #[test]
    fn moving_a_tab_keeps_the_active_one_active() {
        let moved = |active: usize, from: usize, to: usize| {
            let mut tabs = Tabs::new(&plain(&[1]));
            for p in 2..=4 {
                tabs.open_tab(p, &none());
            }
            tabs.select(active);
            tabs.move_tab(from, to);
            let order: Vec<PaneId> = tabs.iter().map(|t| panes(t)[0]).collect();
            let titles: Vec<&str> = (0..4).map(|i| tabs.title(i)).collect();
            let expected: Vec<String> = order.iter().map(|p| format!("Tab {p}")).collect();
            assert_eq!(titles, expected);
            (order, panes(tabs.active())[0])
        };
        assert_eq!(moved(0, 0, 2), (vec![2, 3, 1, 4], 1));
        assert_eq!(moved(1, 0, 2), (vec![2, 3, 1, 4], 2));
        assert_eq!(moved(2, 0, 2), (vec![2, 3, 1, 4], 3));
        assert_eq!(moved(1, 3, 0), (vec![4, 1, 2, 3], 2));
        assert_eq!(moved(3, 0, 1), (vec![2, 1, 3, 4], 4));
        assert_eq!(moved(2, 1, 1), (vec![1, 2, 3, 4], 3));
        assert_eq!(moved(2, 1, 9), (vec![1, 2, 3, 4], 3));
    }

    #[test]
    fn a_tab_key_survives_reordering_and_goes_with_the_tab() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        let key = tabs.tab_key(1).unwrap();
        tabs.move_tab(1, 0);
        assert_eq!(tabs.index_of_key(key), Some(0));
        assert_eq!(panes(&tabs.tab(0).unwrap().tree), [2]);
        tabs.close_tab(0);
        assert_eq!(tabs.index_of_key(key), None);
    }

    #[test]
    fn a_last_pane_can_leave_and_return_to_the_same_tab() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let (key, detached) = tabs.detach_pane(1, 1, "/root").unwrap();
        assert!(panes(tabs.active()).is_empty());
        assert_eq!(tabs.count(), 1);
        assert_eq!(detached.leaf["cwd"], "/root");
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(1));
        assert_eq!(panes(tabs.active()), [1]);
    }

    /// #268: a tab left with only a browser pane is not empty: the pane coming back joins it.
    #[test]
    fn a_pane_returning_to_a_tab_of_only_a_browser_pane_keeps_that_pane() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.set_browser(2, json!({"url": "http://localhost:5173/"}));
        let (key, detached) = tabs.detach_pane(1, 2, "/root").unwrap();
        assert_eq!(panes(tabs.active()), [2]);
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(1));
        assert_eq!(panes(tabs.active()).len(), 2);
        assert!(crate::browser_pane::is_browser_leaf(tabs.leaf(2).unwrap()));
    }

    #[test]
    fn a_split_beside_a_pane_in_another_tab_leaves_the_tab_on_screen() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        assert_eq!(tabs.active_index(), 1);
        assert!(tabs.split_beside(1, Dir::Row, 3, &none()));
        assert_eq!(tabs.active_index(), 1, "the tab on screen stays");
        assert_eq!(panes(&tabs.tab(0).unwrap().tree), [1, 3]);
        assert_eq!(panes(tabs.active()), [2]);
        assert!(!tabs.split_beside(9, Dir::Row, 4, &none()), "no tab holds it");
        assert_eq!(tabs.active_index(), 1);
    }

    /// What the user called the tab stays on the pane it named, once another one comes beside it.
    #[test]
    fn the_pane_a_title_named_keeps_it_when_another_comes_beside_it() {
        let titled = || {
            let mut tabs = Tabs::new(&plain(&[1]));
            tabs.open_tab(2, &none());
            tabs.rename_tab(0, "Backend");
            tabs
        };
        let mut tabs = titled();
        assert!(tabs.split_beside(1, Dir::Row, 3, &none()));
        assert_eq!([1, 3].map(|pane| tabs.name_of(pane)), [Some("Backend"), None]);
        assert!(tabs.user_named(1));
        // With two of them there it is the tab's alone.
        tabs.unname(1);
        assert!(tabs.split_beside(1, Dir::Row, 4, &none()));
        assert_eq!(tabs.name_of(1), None);

        let mut tabs = titled();
        assert!(tabs.move_pane(2, 0, 1));
        assert_eq!([1, 2].map(|pane| tabs.name_of(pane)), [Some("Backend"), None]);
    }

    #[test]
    fn a_detached_pane_returns_beside_the_tabs_live_selection() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        let (key, detached) = tabs.detach_pane(2, 2, "/root").unwrap();
        tabs.open_tab(3, &none());
        tabs.move_tab(0, 1);
        assert_eq!(tabs.attach_pane(key, Some(1), &detached.leaf), Some(2));
        assert_eq!(panes(&tabs.tab(1).unwrap().tree), [1, 2]);
    }

    /// Closing a workspace's tab whose only pane is out in its own window closes that
    /// window and the tab (`Workspace::close_tab_at`). Alt+T then must not open a tab without a
    /// pane: the sidebar's workspace row indexes its panes (`panes[0]` in `tab_rows`) and panics.
    #[test]
    fn a_tab_closed_while_its_pane_is_out_does_not_come_back_empty() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.set_workspace(1, Some(("ws".into(), "/root".into())));
        tabs.detach_pane(2, 2, "/root").unwrap();
        assert_eq!(tabs.close_tab(1), Vec::<PaneId>::new());
        assert_eq!(tabs.count(), 1);
        if let Some(back) = tabs.reopen() {
            assert!(!back.is_empty(), "Alt+T reopened a tab with no pane");
        }
        assert!(tabs.iter().all(|t| !panes(t).is_empty()), "an open tab holds no pane");
    }

    /// A workspace lives in one tab. Closed, opened again from the sidebar, then
    /// Alt+T: a second tab of it must not open.
    #[test]
    fn a_workspace_lives_in_one_tab_also_after_alt_t() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let saved = || Tab {
            title: "W".into(),
            tree: tree::create_leaf("pane-5", None),
            workspace_id: Some("w".into()),
            open_root: None,
            place: None,
        };
        tabs.open_saved(saved());
        tabs.close_tab(tabs.tab_of_workspace("w").unwrap());
        // Opened again from the sidebar, then Alt+T.
        tabs.open_saved(saved());
        tabs.reopen();
        let showing = tabs.session_tabs().iter().filter(|t| t.workspace_id.as_deref() == Some("w"));
        assert_eq!(showing.count(), 1, "the workspace is open in two tabs");
    }

    /// A pane torn off into its own window keeps its tab (`detach_pane`: "keeps that
    /// tab open"). When the tab's last pane in the tree then closes (its shell exits), the window's
    /// pane must still find its tab, or closing that window kills its shell without a word.
    #[test]
    fn a_pane_out_in_its_window_can_always_come_back() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.open_tab(3, &none());
        let (key, detached) = tabs.detach_pane(2, 1, "/root").unwrap();
        tabs.close_pane(1);
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(2), "no tab to come back to");
    }

    /// The same through a move (a header dropped on another tab's row), and a tab whose pane out
    /// ended there goes with its last docked pane after all.
    #[test]
    fn a_tab_with_a_pane_out_stays_through_a_move_and_goes_once_none_is_out() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.open_tab(3, &none());
        let (key, detached) = tabs.detach_pane(2, 1, "/root").unwrap();
        assert!(tabs.move_pane(1, 1, 3));
        assert_eq!(tabs.count(), 2);
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(2));
        tabs.detach_pane(2, 2, "/root").unwrap();
        tabs.forget_torn_off(2);
        assert!(tabs.remove_empty_tab(key));
        assert_eq!(tabs.count(), 1);
    }

    #[test]
    fn a_torn_off_leaf_takes_the_setters_outside_every_tab() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        let (_, detached) = tabs.detach_pane(2, 1, "/root").unwrap();
        let leaf = Tabs::edit_lone(&detached.leaf, |t| {
            t.set_shell(2, Some("cmd"));
            t.set_account(2, Some("acc1"));
        });
        assert_eq!(leaf["shell"], "cmd");
        assert_eq!(leaf["accountId"], "acc1");
        assert_eq!(tree::id_of(&leaf), tree::id_of(&detached.leaf));
        // The tab it came from has not seen it.
        assert_eq!(tabs.leaf(2), None);
    }

    /// A saved tab whose leaf carries the id of a pane out in its window gets a fresh id: the
    /// app keys a pane's shell by its id, so a shared one would end the window's shell.
    #[test]
    fn a_saved_tab_never_takes_the_id_of_a_pane_out_in_its_window() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.detach_pane(2, 1, "/root").unwrap();
        let saved = Tab {
            title: "W".into(),
            tree: tree::create_leaf("pane-2", None),
            workspace_id: Some("w".into()),
            open_root: None,
            place: None,
        };
        let started = tabs.open_saved(saved);
        assert_eq!(started.len(), 1);
        assert_ne!(started[0], 2, "the pane out in its window shares its id");
    }

    #[test]
    fn a_leaf_id_spelled_otherwise_gets_one_lookups_find() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let tree = tree::create_leaf("pane-07", None);
        let started = tabs.open_saved(plain_tab("T".into(), tree));
        assert_eq!(started.len(), 1);
        assert!(tabs.leaf(started[0]).is_some(), "pane {} has no leaf", started[0]);
    }

    #[test]
    fn a_closed_tab_comes_back_with_its_layout_newest_first() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let p = tabs.next_pane_id();
        tabs.split(1, Dir::Row, p, &none());
        let id = tree::id_of(tabs.active()).to_owned();
        tabs.set_sizes(&id, 0, 0.3, 0.7);
        let layout = tabs.active().clone();
        let q = tabs.next_pane_id();
        tabs.open_tab(q, &none());
        tabs.close_tab(0);
        tabs.close_tab(0);
        assert_eq!(tabs.count(), 0);
        // The one closed last first.
        assert_eq!(tabs.reopen(), Some(vec![q]));
        assert_eq!(tabs.title(0), "Tab 2");
        assert_eq!(tabs.reopen(), Some(vec![1, p]));
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(tabs.title(1), "Tab 1");
        assert_eq!(tabs.active(), &layout);
        assert_eq!(tabs.reopen(), None);
    }

    #[test]
    fn a_closed_tab_can_be_taken_and_given_back() {
        let mut tabs = Tabs::new(&plain(&[1]));
        for _ in 0..2 {
            let pane = tabs.next_pane_id();
            tabs.open_tab(pane, &none());
        }
        let titles = [1, 2].map(|index| tabs.title(index).to_string());
        tabs.close_tab(2);
        tabs.close_tab(1);
        assert!(tabs.take_closed(|_| false).is_empty());
        let mut taken = tabs.take_closed(|tab| tab.title == titles[0]);
        assert!(tabs.reopen().is_some() && tabs.title(1) == titles[1]);
        assert!(!tabs.has_closed() && taken.len() == 1);
        tabs.give_closed(taken.remove(0));
        assert!(tabs.reopen().is_some() && tabs.title(2) == titles[0]);
    }

    #[test]
    fn a_reopened_tab_never_shares_a_pane_id() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.close_tab(1);
        // Pane 2's id is handed out again before the reopen (it cannot be by the counter, but a
        // restored tree can carry anything); the reopened pane gets a fresh one.
        tabs.open_tab(2, &none());
        let back = tabs.reopen().unwrap();
        assert_eq!(back.len(), 1);
        assert_ne!(back[0], 2);
        assert_eq!(tabs.tab_of(back[0]), Some(2));
        // Leaves this app cannot name are renamed too, and the counter moves past what is kept.
        let mut tabs = Tabs::new(&plain(&[1]));
        let tree = json!({"type": "split", "id": "split-40", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "placeholder", "name": "Anna"},
                         {"type": "leaf", "id": "pane-30"}]});
        tabs.remember(plain_tab("T".into(), tree), None);
        assert_eq!(tabs.reopen(), Some(vec![41, 30]));
        assert_eq!(tree::find_leaf(tabs.active(), "pane-41").unwrap()["name"], "Anna");
        assert_eq!(tabs.next_pane_id(), 42);
    }

    /// A pane closed out of a split comes back in its place with its size, the others with what was
    /// noted of them meanwhile; beside the first pane once they were moved, and in a tab of its own
    /// once its tab is gone.
    #[test]
    fn a_closed_pane_comes_back_where_it_was() {
        let of = |id: u64| tree::create_leaf(&leaf_id(id), Some("/w"));
        let split = serde_json::json!({"type": "split", "id": "split-1", "direction": "column",
            "sizes": [0.2, 0.5, 0.3], "children": [of(1), of(2), of(3)]});
        let mut tabs = Tabs::empty();
        tabs.open_tab_as(plain_tab("Web".into(), split.clone()));
        let close = |tabs: &mut Tabs, pane: PaneId| {
            let leaf = tabs.leaf(pane).unwrap().clone();
            let key = tabs.tab_key(tabs.tab_of(pane).unwrap()).unwrap();
            tabs.remember_pane(key, &leaf);
            tabs.close_pane(pane);
        };
        let sizes = |tabs: &Tabs| tree::sizes(tabs.active());
        close(&mut tabs, 2);
        assert_eq!(panes(tabs.active()), [1, 3]);
        tabs.set_folder(3, "/elsewhere");
        assert_eq!(tabs.reopen(), Some(vec![2]));
        assert_eq!((panes(tabs.active()), sizes(&tabs)), (vec![1, 2, 3], vec![0.2, 0.5, 0.3]));
        assert_eq!(tabs.leaf(3).unwrap()["cwd"], "/elsewhere", "the other pane's news is lost");
        // Moved meanwhile: beside the first.
        close(&mut tabs, 2);
        tabs.tabs[0].tree = tree::swap_leaves(tabs.active(), &leaf_id(1), &leaf_id(3));
        assert_eq!(tabs.reopen(), Some(vec![2]));
        assert_eq!(panes(tabs.active()).len(), 3);
        // Its tab gone: the tab itself comes back first, as it closed last.
        close(&mut tabs, 2);
        tabs.close_tab(0);
        assert_eq!(tabs.reopen().map(|panes| panes.len()), Some(2));
        tabs.remember(plain_tab("Tab 1".into(), of(9)), Some((TabKey(99), split, Value::Null)));
        assert_eq!(tabs.reopen(), Some(vec![9]));
        assert_eq!((tabs.count(), panes(tabs.active())), (2, vec![9]));
        // The last pane of a tab takes the tab along, title and all.
        tabs.tabs[1].title = "Mine".into();
        close(&mut tabs, 9);
        assert_eq!(tabs.count(), 1);
        tabs.reopen();
        assert_eq!((tabs.count(), tabs.tabs[1].title.as_str()), (2, "Mine"));
    }

    /// The folder of a project gets another name: every tab in it is in the new one, those closed too.
    #[test]
    fn the_tabs_follow_a_folder_that_was_renamed() {
        let of = |id: u64, cwd: &str| tree::create_leaf(&leaf_id(id), Some(cwd));
        let tab = |tree: Node, folder: &str, from: Option<&str>| {
            let from = from.map(str::to_owned);
            let place = Some(Place { from, ..Place::here("/code/shop", folder) });
            Tab { place, open_root: Some(folder.into()), ..plain_tab("Web".into(), tree) }
        };
        let split = serde_json::json!({"type": "split", "id": "split-9", "direction": "row",
            "sizes": [0.5, 0.5], "children": [of(1, "/code/shop/src"), of(2, "/code/shop-old")]});
        let mut tabs = Tabs::empty();
        tabs.open_tab_as(tab(split, "/code/shop.worktrees/fix", Some("/code/shop")));
        tabs.open_tab_as(tab(of(3, "/code/shop"), "/code/shop", None));
        let leaf = tabs.leaf(1).unwrap().clone();
        tabs.remember_pane(tabs.tab_key(0).unwrap(), &leaf);
        tabs.close_pane(1);
        tabs.close_tab(1);

        tabs.move_folders(&Moves::rename("/code/shop", "store", true, false));
        let place = |tabs: &Tabs| tabs.place(tabs.active_index()).unwrap().to_json();
        let fix = serde_json::json!({"project": "/code/store",
            "folder": "/code/store.worktrees/fix", "from": "/code/store"});
        assert_eq!(place(&tabs), fix);
        assert_eq!(tabs.tab(0).unwrap().open_root.as_deref(), Some("/code/store.worktrees/fix"));
        assert_eq!(tabs.leaf(2).unwrap()["cwd"], "/code/shop-old", "a neighbour");
        assert_eq!(tabs.reopen(), Some(vec![3]));
        assert_eq!(tabs.leaf(3).unwrap()["cwd"], "/code/store");
        assert_eq!(place(&tabs)["folder"], "/code/store");
        assert_eq!(tabs.reopen(), Some(vec![1]));
        assert_eq!(tabs.leaf(1).unwrap()["cwd"], "/code/store/src");
        assert_eq!(panes(tabs.active()), [1, 2], "in its old place");
    }

    /// A web page closed beside terminals comes back as that page, also where the others were moved
    /// meanwhile.
    #[test]
    fn a_closed_page_comes_back_as_one() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        let page = tabs.next_pane_id();
        tabs.split(2, Dir::Row, page, &none());
        tabs.set_browser(page, json!({"url": "http://localhost:5173/"}));
        let leaf = tabs.leaf(page).unwrap().clone();
        tabs.remember_pane(tabs.tab_key(0).unwrap(), &leaf);
        tabs.close_pane(page);
        let split = tree::id_of(tabs.active()).to_owned();
        tabs.set_sizes(&split, 0, 0.3, 0.7);
        assert_eq!(tabs.reopen(), Some(vec![page]));
        assert_eq!(tabs.leaf(page).unwrap()["browser"]["url"], "http://localhost:5173/");
    }

    #[test]
    fn only_the_newest_closed_tabs_are_kept() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let most = MAX_CLOSED_TABS as PaneId;
        for p in 2..=most + 3 {
            tabs.open_tab(p, &none());
        }
        for _ in 0..most + 2 {
            tabs.close_tab(0);
        }
        let mut back = Vec::new();
        while let Some(p) = tabs.reopen() {
            back.extend(p);
        }
        assert_eq!(back, (3..=most + 2).rev().collect::<Vec<_>>());
    }

    #[test]
    fn a_panes_picks_go_into_its_leaf() {
        let own = PaneLaunch {
            shell: Some("cmd".into()),
            start_command: Some("ls".into()),
            cwd: Some(PathBuf::from("C:\\x")),
            account: Some("acc-1".into()),
            ssh: Some(json!({"kind": "config-host", "host": "box"})),
            ssh_session: Some("abcd1234".into()),
            ssh_folder: Some("/srv/api".into()),
            project: Vec::new(),
            note: None,
            chat: true,
        };
        let mut tabs = Tabs::new(&[(1, own.clone())]);
        // The number comes last: it is added after the leaf is made.
        assert_eq!(
            tabs.active(),
            &json!({"type": "leaf", "id": "pane-1", "cwd": "C:\\x", "accountId": "acc-1",
                "ssh": {"kind": "config-host", "host": "box"}, "sshSession": "abcd1234",
                "sshFolder": "/srv/api", "startCommand": "ls", "shell": "cmd", "chat": true,
                "number": 1})
        );
        // A split takes the folder, the account and the shell, not the command.
        assert!(tabs.split(1, Dir::Row, 2, &own.split()));
        tabs.set_chat(1, false);
        assert_eq!(tabs.leaf(1).unwrap().get("chat"), None);
        tabs.set_chat(1, true);
        let want = json!({"type": "leaf", "id": "pane-2", "cwd": "C:\\x", "accountId": "acc-1",
            "shell": "cmd", "number": 2});
        assert_eq!(tabs.leaf(2), Some(&want));
        // Back to System: the leaf drops its account.
        tabs.set_account(2, None);
        assert_eq!(tabs.leaf(2).unwrap().get("accountId"), None);
        tabs.set_account(2, Some("acc-2"));
        assert_eq!(tabs.leaf(2).unwrap()["accountId"], "acc-2");
        tabs.set_account(2, Some("acc-1"));
        // The same for a pane's own shell.
        tabs.set_shell(2, None);
        assert_eq!(tabs.leaf(2).unwrap().get("shell"), None);
        tabs.set_shell(2, Some("pwsh"));
        assert_eq!(tabs.leaf(2).unwrap()["shell"], "pwsh");
        tabs.set_shell(2, Some("cmd"));
        tabs.open_tab(3, &none());
        assert_eq!(tabs.leaf(3), Some(&json!({"type": "leaf", "id": "pane-3", "number": 3})));
        // A session id made later is appended.
        tabs.set_ssh_session(3, "s9");
        let keys: Vec<&String> = tabs.leaf(3).unwrap().as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "number", "sshSession"]);
        tabs.set_meta(3, Map::from_iter([("sshSession".to_owned(), Value::Null)]));
        // A target switch sets all of the target, and back to local takes all of it off.
        let place = ServerPlace::new("p1", "/srv/api").unwrap();
        let there =
            PaneLaunch { ssh_session: Some("abcd1234".into()), ..PaneLaunch::on_server(&place) };
        tabs.set_ssh(3, &there);
        let leaf = PaneLaunch::of_leaf(tabs.leaf(3).unwrap());
        assert_eq!((&leaf, leaf.server_place()), (&there, Some(place)));
        tabs.set_ssh(3, &none());
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(3).unwrap()), none());
        // And back out, as a reopen starts them.
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(1).unwrap()), own);
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(2).unwrap()), own.split());
        assert_eq!(
            PaneLaunch::of_leaf(&json!({"shell": "", "startCommand": "  ", "cwd": 3})),
            none()
        );
        // A grid of several keeps each pane's own.
        let tabs = Tabs::new(&[(1, own.clone()), (2, none()), (3, own.split())]);
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(1).unwrap()), own);
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(2).unwrap()), none());
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(3).unwrap()), own.split());
    }

    #[test]
    fn drawing_and_focus_read_a_broken_split_alike() {
        // No direction: a row. A missing or bad size: all even, never shares past the area.
        let odd = json!({"type": "split", "id": "s", "sizes": [0.5, null, 0.5], "children": [
            {"type": "leaf", "id": "pane-1"}, {"type": "leaf", "id": "pane-2"},
            {"type": "leaf", "id": "pane-3"}]});
        assert_eq!(axis(&odd), Dir::Row);
        assert_eq!(shares(&odd), [1.0 / 3.0; 3]);
        let r = rects(&odd, AREA);
        assert!(r.iter().all(|(_, r)| close(r.w, 100.0 / 3.0) && close(r.h, 100.0)), "{r:?}");
        assert_eq!(neighbor(&r, 1, Toward::Right), Some(2));
        for sizes in [json!([1, 0, 1]), json!([1, -1, 1]), json!([1, 1]), json!("x")] {
            let mut split = odd.clone();
            split["sizes"] = sizes;
            assert_eq!(shares(&split), [1.0 / 3.0; 3], "{split}");
        }
        let mut column = odd.clone();
        column["direction"] = json!("column");
        column["sizes"] = json!([2, 1, 1]);
        assert_eq!(axis(&column), Dir::Column);
        assert_eq!(shares(&column), [0.5, 0.25, 0.25]);
    }

    #[test]
    fn sizes_go_only_to_a_divider_that_is_still_there() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        let id = tree::id_of(tabs.active()).to_owned();
        let before = tabs.active().clone();
        // A drag that began over a row of three, after its third pane went.
        tabs.set_sizes(&id, 1, 0.3, 0.3);
        tabs.set_sizes("split-99", 0, 0.3, 0.7);
        assert_eq!(tabs.active(), &before);
        tabs.set_sizes(&id, 0, 0.3, 0.7);
        assert_eq!(tree::sizes(tabs.active()), [0.3, 0.7]);
        assert_eq!(find_split(tabs.active(), &id), Some(tabs.active()));
        assert_eq!(find_split(tabs.active(), "pane-1"), None);
    }

    /// A new pane has no name, and a number of its own as long as it is there: also out in its own
    /// window, and after its tab came back.
    #[test]
    fn a_new_pane_has_a_number_and_no_name() {
        let mut tabs = Tabs::new(&plain(&[1, 2, 3]));
        let number = |tabs: &Tabs, pane| tabs.leaf(pane).and_then(number_of);
        assert_eq!([1, 2, 3].map(|p| number(&tabs, p)), [Some(1), Some(2), Some(3)]);
        assert!([1, 2, 3].iter().all(|&p| tabs.name_of(p).is_none()));
        tabs.close_pane(2);
        tabs.open_tab(9, &none());
        assert_eq!(number(&tabs, 9), Some(2), "the smallest that is free");
        let (key, detached) = tabs.detach_pane(9, 9, "/w").unwrap();
        tabs.open_tab(10, &none());
        assert_eq!(number(&tabs, 10), Some(4), "2 is still pane 9's");
        tabs.attach_pane(key, None, &detached.leaf);
        assert_eq!(number(&tabs, 9), Some(2));
        // Another pane took the number meanwhile: the one that comes back gets a new one.
        let index = tabs.tab_of(10).unwrap();
        tabs.close_tab(index);
        tabs.open_tab(11, &none());
        assert_eq!(number(&tabs, 11), Some(4));
        tabs.reopen();
        assert_eq!((number(&tabs, 11), number(&tabs, 10)), (Some(4), Some(5)));
    }

    /// The names every pane had before they came from the work go as a layout is opened, unless
    /// somebody chose one.
    #[test]
    fn the_first_names_of_old_are_no_names() {
        let leaf = |id: u64, name: &str, by: Option<&str>| {
            let mut leaf = json!({"type": "leaf", "id": leaf_id(id), "name": name});
            if let Some(by) = by {
                leaf["nameBy"] = name_note(by, name, None);
            }
            leaf
        };
        let leaves = vec![
            leaf(1, "Horst", None),
            leaf(2, "Gudrun 2", None),
            leaf(3, "Otto", Some("user")),
            leaf(4, "Backend", None),
        ];
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.25, 0.25, 0.25, 0.25], "children": leaves});
        let named = |tabs: &Tabs, panes: Vec<PaneId>| {
            panes.iter().map(|&p| tabs.name_of(p).map(str::to_owned)).collect::<Vec<_>>()
        };
        let want = [None, None, Some("Otto".to_owned()), Some("Backend".to_owned())];
        let restored = Tabs::from_session(vec![plain_tab("T".into(), tree.clone())], 0).unwrap();
        assert_eq!(named(&restored, vec![1, 2, 3, 4]), want);
        let mut tabs = Tabs::new(&plain(&[9]));
        let opened = tabs.open_saved(plain_tab("T".into(), tree));
        assert_eq!(named(&tabs, opened), want);
        assert!(tabs.rename(9, "Horst") && tabs.name_of(9).is_some(), "typed by the user");
        assert!(tabs.unname(9) && !tabs.unname(9) && tabs.name_of(9).is_none());
    }

    #[test]
    fn a_pane_on_a_server_goes_by_it_until_somebody_names_it() {
        let mut tabs = Tabs::new(&plain(&[1, 2, 3]));
        assert!(!tabs.name_by_server(1, None), "a pane here lost its name");
        assert!(tabs.name_by_server(1, Some("Web server")) && tabs.name_by_server(2, Some("web")));
        assert_eq!((tabs.name_of(1), tabs.name_of(2)), (Some("Web server"), Some("web")));
        assert!(!tabs.user_named(1) && !tabs.name_by_server(2, Some("web")), "named once more");
        // A second one is told apart, but not as the server "web 2" would be.
        assert!(tabs.name_by_server(3, Some("web")));
        assert_eq!(tabs.name_of(3), Some("web (2)"));
        // Moved to another server, and back to this computer: never the server it was on.
        assert!(tabs.name_by_server(3, Some("db")));
        assert_eq!(tabs.name_of(3), Some("db"));
        assert!(tabs.name_by_server(3, None));
        assert!(tabs.name_of(3).is_none() && tabs.named_by(3).is_none());
        // A name the user or an agent gave stays.
        assert!(tabs.rename(1, "Deploys") && !tabs.name_by_server(1, Some("db")));
        assert!(tabs.rename_by(2, "Logs", "agent", None) && !tabs.name_by_server(2, Some("db")));
        assert_eq!((tabs.name_of(1), tabs.name_of(2)), (Some("Deploys"), Some("Logs")));
    }

    #[test]
    fn rename_and_colour_patch_the_leaf_wherever_it_is() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        // Pane 1 is in the background tab now.
        assert!(tabs.rename(1, "  Frontend UI  "));
        assert_eq!(tabs.name_of(1), Some("Frontend UI"));
        // Blank and unchanged are no rename.
        assert!(!tabs.rename(1, "   "));
        assert!(!tabs.rename(1, "Frontend UI"));
        assert_eq!(tabs.name_of(1), Some("Frontend UI"));
        assert!(tabs.rename(1, &"x".repeat(150)));
        assert_eq!(tabs.name_of(1).unwrap().len(), 100);
        assert!(!tabs.rename(9, "Nobody"));
        // Whose a name is (#553): a typed one the user's, and one an agent or the session's title
        // gave says so until the user types a name.
        assert!(tabs.user_named(1) && !tabs.user_named(2) && !tabs.user_named(9));
        assert!(tabs.rename_by(1, "fixing login", "agent", Some("s1")));
        assert_eq!((tabs.named_by(1), tabs.named_in(1)), (Some("agent"), Some("s1")));
        assert!(!tabs.user_named(1));
        assert!(tabs.rename_by(1, "Fix login", "title", None));
        assert_eq!((tabs.named_by(1), tabs.named_in(1)), (Some("title"), None));
        // The name it has, given again: who gave it changes, and an agent's session with it.
        assert!(tabs.rename_by(1, "Fix login", "agent", Some("s1")));
        assert!(!tabs.rename_by(1, "Fix login", "agent", Some("s1")), "nothing new");
        assert!(tabs.rename_by(1, "Fix login", "agent", Some("s2")));
        assert_eq!((tabs.named_by(1), tabs.named_in(1)), (Some("agent"), Some("s2")));
        // The rename field left as it was (it commits on a click away) claims nothing.
        assert!(!tabs.rename(1, " Fix login "));
        assert_eq!((tabs.named_by(1), tabs.named_in(1)), (Some("agent"), Some("s2")));
        // A name the user typed stays theirs.
        assert!(tabs.rename(1, "Fix it"));
        assert_eq!((tabs.named_by(1), tabs.user_named(1)), (Some("user"), true));
        assert!(!tabs.rename_by(1, "Fix it", "agent", None), "not over the user's");
        assert!(tabs.user_named(1));
        // A name cut to its length keeps its note, and a note left behind by a rename that does not
        // know it says nothing.
        assert!(tabs.rename_by(1, &"y".repeat(50), "title", None));
        assert_eq!(tabs.named_by(1), Some("title"));
        tabs.set_meta(1, Map::from_iter([("name".to_owned(), Value::from("Typed elsewhere"))]));
        assert_eq!((tabs.named_by(1), tabs.user_named(1)), (None, true));
        assert!(tabs.rename(1, "Mine"));
        assert_eq!(tabs.named_by(1), Some("user"));
        // A first name the user typed is theirs too.
        assert!(tabs.rename(1, "Otto") && tabs.user_named(1));
    }

    #[test]
    fn a_pane_moves_to_an_edge_of_another() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        assert!(tabs.move_to_edge(2, 1, Edge::Top));
        let r = rects(tabs.active(), AREA);
        // 2 above 1, each the full width.
        assert_eq!(panes(tabs.active()), [2, 1]);
        assert!(close(r[0].1.h, 50.0) && close(r[0].1.w, 100.0), "{r:?}");
        assert!(!tabs.move_to_edge(1, 1, Edge::Left));
        assert!(!tabs.move_to_edge(1, 9, Edge::Left));
        // Names travel with the leaf.
        assert!(tabs.rename(2, "Api"));
        tabs.move_to_edge(2, 1, Edge::Right);
        assert_eq!(tabs.name_of(2), Some("Api"));
    }

    #[test]
    fn a_pane_moves_to_another_tab_with_what_it_carries() {
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.open_tab(3, &none());
        tabs.set_account(1, Some("acc1"));
        assert!(tabs.rename(1, "Api"));
        // Into tab 1, beside 3: the active tab becomes tab 1, pane 1 to the right of 3.
        assert!(tabs.move_pane(1, 1, 3));
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(panes(tabs.active()), [3, 1]);
        assert_eq!(panes(tabs.iter().next().unwrap()), [2]);
        assert_eq!((tabs.name_of(1), tabs.leaf(1).and_then(number_of)), (Some("Api"), Some(1)));
        assert_eq!(tree::find_leaf(tabs.active(), "pane-1").unwrap()["accountId"], "acc1");
        // Its own tab, a tab out of range, a beside elsewhere: nothing.
        assert!(!tabs.move_pane(1, 1, 3));
        assert!(!tabs.move_pane(1, 7, 3));
        assert!(!tabs.move_pane(2, 1, 2));
        assert!(!tabs.move_pane(9, 0, 2));
        // The last pane of a tab takes the tab with it, and it is not one to reopen.
        assert!(tabs.move_pane(2, 1, 1));
        assert_eq!(tabs.count(), 1);
        assert_eq!(tabs.active_index(), 0);
        assert_eq!(panes(tabs.active()), [3, 1, 2]);
        assert!(!tabs.has_closed());
    }

    fn shown(tabs: &Tabs) -> Vec<(PaneId, i32, i32)> {
        let round = |(p, r): (PaneId, Rect)| (p, r.w.round() as i32, r.h.round() as i32);
        rects(tabs.active(), AREA).into_iter().map(round).collect()
    }

    /// WHEN a tab is let go on a pane THEN its panes join at that side, and the tab is gone.
    #[test]
    fn a_tab_joins_the_panes_of_another() {
        // Three side by side and a tab of one: four, all as wide.
        let mut tabs = Tabs::new(&plain(&[1]));
        assert!(tabs.split(1, Dir::Row, 2, &none()) && tabs.split(2, Dir::Row, 3, &none()));
        tabs.open_tab(4, &none());
        assert!(tabs.rename_tab(1, "Backend"));
        tabs.set_account(4, Some("acc1"));
        tabs.set_starter(4, Some(1));
        tabs.select(0);
        assert!(tabs.join_tab(1, 2, Edge::Left));
        assert_eq!(shown(&tabs), [(1, 25, 100), (4, 25, 100), (2, 25, 100), (3, 25, 100)]);
        assert_eq!((tabs.count(), tabs.active_index(), tabs.has_closed()), (1, 0, false));
        // With what it carries, and by the name its tab had.
        let leaf = tabs.leaf(4).unwrap();
        assert_eq!((leaf["accountId"].as_str(), starter_of(leaf)), (Some("acc1"), Some(1)));
        assert_eq!((tabs.name_of(4), number_of(leaf)), (Some("Backend"), Some(4)));

        // One with an arrangement of its own keeps it, on whichever side; an earlier tab that goes
        // shifts the one that takes it.
        let mut tabs = Tabs::new(&plain(&[1]));
        assert!(tabs.split(1, Dir::Column, 2, &none()));
        tabs.open_tab(3, &none());
        assert!(tabs.join_tab(0, 3, Edge::Right));
        assert_eq!(shown(&tabs), [(3, 50, 100), (1, 50, 50), (2, 50, 50)]);
        assert_eq!((tabs.count(), tabs.active_index()), (1, 0));
        // Its row under one pane of them.
        tabs.open_tab(5, &none());
        assert!(tabs.split(5, Dir::Row, 6, &none()));
        assert!(tabs.join_tab(1, 3, Edge::Bottom));
        assert_eq!(shown(&tabs), [(3, 50, 50), (5, 25, 50), (6, 25, 50), (1, 50, 50), (2, 50, 50)]);
        let mut splits = tree::all_node_ids(tabs.active());
        splits.sort_unstable();
        let all = splits.len();
        splits.dedup();
        assert_eq!(splits.len(), all, "an id twice");
    }

    /// WHEN a pane would get too small, or the tab is the pane's own, THEN nothing moves.
    #[test]
    fn a_tab_that_does_not_fit_stays_where_it_is() {
        let mut tabs = Tabs::new(&plain(&[1]));
        for p in 2..=12 {
            assert!(tabs.split(1, Dir::Row, p, &none()));
        }
        tabs.open_tab(13, &none());
        let was = tabs.iter().cloned().collect::<Vec<_>>();
        assert!(!tabs.join_tab(1, 5, Edge::Left), "a sliver");
        assert!(!tabs.join_tab(1, 13, Edge::Left), "its own");
        assert!(!tabs.join_tab(1, 99, Edge::Left) && !tabs.join_tab(7, 1, Edge::Left));
        assert_eq!(tabs.iter().cloned().collect::<Vec<_>>(), was);
        // Under one of them there is room.
        assert!(tabs.join_tab(1, 5, Edge::Bottom));
        assert_eq!(panes(tabs.active()).len(), 13);
    }

    /// WHEN a pane of the tab is out in a window of its own THEN its tab stays for it.
    #[test]
    fn a_joined_tab_stays_while_a_pane_of_it_is_out() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        assert!(tabs.split(2, Dir::Row, 3, &none()));
        let (key, _) = tabs.detach_pane(3, 2, "").unwrap();
        assert!(tabs.join_tab(1, 1, Edge::Right));
        assert_eq!((tabs.count(), panes(tabs.active())), (2, vec![1, 2]));
        assert!(tabs.index_of_key(key).is_some());
    }

    /// A pane let go where nothing is open is in a tab of its own there, as it was.
    #[test]
    fn a_pane_moves_to_a_new_tab_of_a_place() {
        let place = Place::here("shop", "/shop-fix");
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        assert!(tabs.rename(1, "Api"));
        assert!(tabs.move_pane_to_new_tab(1, Some(place.clone())));
        assert_eq!((tabs.count(), tabs.active_index()), (2, 1));
        assert_eq!((panes(tabs.active()), tabs.name_of(1)), (vec![1], Some("Api")));
        assert!(tabs.place(1).is_some_and(|at| at.same(&place, false)));
        // The last one of its tab takes that along.
        assert!(tabs.move_pane_to_new_tab(2, Some(place.clone())));
        assert_eq!(tabs.count(), 2);
        assert!(tabs.place(1).is_some_and(|at| at.same(&place, false)));
        assert!(!tabs.move_pane_to_new_tab(9, None));
    }

    /// #940: a block pane moved to another tab still shows its block.
    #[test]
    fn a_block_pane_moves_with_its_block() {
        use crate::window_layout::{Block, pane_block};
        let mut tabs = Tabs::new(&plain(&[1, 2]));
        tabs.open_tab(3, &none());
        tabs.set_block(1, Block::Files);
        assert!(tabs.move_pane(1, 1, 3));
        let leaf = tree::find_leaf(tabs.active(), "pane-1").unwrap();
        assert_eq!(pane_block(leaf), Some(Block::Files));
    }

    #[test]
    fn a_moved_leaf_keeps_what_it_carries_in_order() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        let leaf = json!({"type": "leaf", "id": "pane-1", "cwd": "C:\\x", "agentSession": "s",
            "shell": "cmd", "name": "Otto", "fontSize": 15});
        tabs.tabs[0].tree = json!({"type": "split", "id": "split-9", "direction": "column",
            "sizes": [0.5, 0.5], "children": [leaf, {"type": "leaf", "id": "pane-5", "name": "Emil"}]});
        assert!(tabs.move_pane(1, 1, 2));
        // createLeaf(id, cwd), then the carried fields in setLeafMeta's order; the rest stays behind.
        let moved = tabs.leaf(1).unwrap();
        let keys: Vec<&String> = moved.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "cwd", "name", "fontSize", "shell"]);
        // The tab it left is a single leaf again.
        assert_eq!(
            tabs.iter().next().unwrap(),
            &json!({"type": "leaf", "id": "pane-5", "name": "Emil"})
        );
        // An earlier tab that empties shifts the target's index.
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        assert!(tabs.move_pane(1, 2, 3));
        assert_eq!(tabs.count(), 2);
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(panes(tabs.active()), [3, 1]);
    }

    #[test]
    fn a_tab_is_renamed_to_the_trimmed_title() {
        let mut tabs = Tabs::new(&plain(&[1]));
        tabs.open_tab(2, &none());
        assert!(tabs.rename_tab(0, "  Backend  "));
        assert_eq!(tabs.title(0), "Backend");
        assert!(!tabs.rename_tab(0, "   "));
        assert!(!tabs.rename_tab(0, "Backend"));
        assert!(!tabs.rename_tab(5, "Nope"));
        assert_eq!((tabs.title(0), tabs.title(1)), ("Backend", "Tab 2"));
        // The title travels with its tab and comes back with Alt+T.
        tabs.move_tab(0, 1);
        assert_eq!(tabs.title(1), "Backend");
        tabs.close_tab(1);
        tabs.reopen();
        assert_eq!(tabs.title(1), "Backend");
    }

    #[test]
    fn a_saved_session_comes_back_as_it_was_written() {
        let ws_tab = Tab {
            title: "Web".into(),
            tree: json!({"type": "split", "id": "split-7", "direction": "row", "sizes": [0.3, 0.7],
                "children": [{"type": "leaf", "id": "pane-5", "cwd": "/w", "name": "Api",
                              "number": 2},
                             {"type": "leaf", "id": "pane-6", "cwd": "/w/x", "number": 1}]}),
            workspace_id: Some("ws-1".into()),
            open_root: Some("/w".into()),
            place: None,
        };
        let plain = plain_tab("Tab 2".into(), json!({"type": "leaf", "id": "pane-9", "number": 3}));
        let saved = vec![ws_tab.clone(), plain.clone()];
        let tabs = Tabs::from_session(saved.clone(), 1).unwrap();
        // Nothing changes on the way in: what is written back is what was read.
        assert_eq!(tabs.session_tabs(), saved.as_slice());
        assert_eq!(tabs.active_index(), 1);
        let snap = crate::session::snapshot(tabs.session_tabs(), tabs.active_index());
        let mut config = serde_json::Map::new();
        config.insert("lastLayout".into(), snap.clone());
        config.insert("workspaces".into(), json!([{"id": "ws-1", "name": "Web", "rootCwd": "/w"}]));
        let back = crate::session::restore(&config).unwrap();
        assert_eq!(back.tabs, saved);
        assert_eq!(back.active, 1);
        // New ids go on after the restored ones.
        let mut tabs = tabs;
        assert_eq!(tabs.next_pane_id(), 10);
        // An active index past the end is the last tab; no tab is no session.
        assert_eq!(Tabs::from_session(saved, 9).unwrap().active_index(), 1);
        assert!(Tabs::from_session(Vec::new(), 0).is_none());
    }

    /// An older version let the user colour a pane: the colour goes as the layout is read, from the
    /// last session and from a saved tab alike, and nothing else of the leaf does.
    #[test]
    fn a_stored_colour_goes_and_the_rest_stays() {
        let leaf = |id: &str, colour: bool| {
            let mut leaf = json!({"type": "leaf", "id": id, "cwd": "/w", "name": "Api",
                "number": 1});
            if colour {
                leaf["color"] = json!("#5fa3a3");
            }
            leaf
        };
        let mut tabs = Tabs::from_session(vec![plain_tab("A".into(), leaf("pane-1", true))], 0);
        let tabs = tabs.as_mut().unwrap();
        assert_eq!(tabs.active(), &leaf("pane-1", false));
        let opened = tabs.open_saved(plain_tab("B".into(), leaf("pane-7", true)));
        assert!(tabs.leaf(opened[0]).unwrap().get("color").is_none());
    }

    #[test]
    fn a_session_with_odd_or_twice_used_ids_gets_fresh_ones() {
        let a = plain_tab("A".into(), json!({"type": "leaf", "id": "pane-3"}));
        let b = plain_tab(
            "B".into(),
            json!({"type": "split", "id": "s", "direction": "row",
            "sizes": [0.5, 0.5], "children": [{"type": "leaf", "id": "pane-3", "name": "Api"},
                                              {"type": "leaf", "id": "x"}]}),
        );
        let tabs = Tabs::from_session(vec![a, b], 0).unwrap();
        let all: Vec<PaneId> = tabs.iter().flat_map(panes).collect();
        assert_eq!(all, [3, 4, 5]);
        assert_eq!(tabs.name_of(4), Some("Api"));
        let numbers = all.iter().map(|&p| tabs.leaf(p).and_then(number_of));
        assert_eq!(numbers.collect::<Vec<_>>(), [Some(1), Some(2), Some(3)]);
    }

    #[test]
    fn a_grid_opens_with_its_cells_picks() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let cell = |cwd: &str| Some(Map::from_iter([("cwd".to_owned(), Value::from(cwd))]));
        let tab = Tab {
            title: "W".into(),
            tree: Value::Null,
            workspace_id: Some("w".into()),
            open_root: Some("/r".into()),
            place: None,
        };
        let opened = tabs.open_grid((1, 2), &[cell("/r"), cell("/r/x")], tab.clone());
        assert_eq!(opened, [2, 3]);
        assert_eq!(tabs.leaf(3).unwrap()["cwd"], "/r/x");
        assert_eq!(tabs.tab_of_workspace("w"), Some(1));
        assert!(tabs.open_grid((0, 2), &[], tab).is_empty());
        assert_eq!(tabs.count(), 2);
    }

    #[test]
    fn a_saved_workspace_opens_as_a_linked_tab_with_free_ids() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let tree = json!({"type": "split", "id": "split-9", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "pane-1", "cwd": "/w", "name": "Api"},
                         {"type": "leaf", "id": "pane-7", "cwd": "/w/x"}]});
        let link = (Some("ws-1".to_string()), Some("/w".to_string()));
        let tab =
            Tab { title: "Web".into(), tree, workspace_id: link.0, open_root: link.1, place: None };
        // pane-1 is open already: that leaf gets a fresh id, its name stays.
        let opened = tabs.open_saved(tab);
        assert_eq!(opened, [10, 7]);
        assert_eq!((tabs.active_index(), tabs.title(1)), (1, "Web"));
        assert_eq!(tabs.name_of(10), Some("Api"));
        assert_eq!(tabs.name_of(7), None);
        assert_eq!(tabs.tab_of_workspace("ws-1"), Some(1));
        assert_eq!(tabs.tab_of_workspace("nope"), None);
        tabs.set_workspace(1, None);
        assert_eq!(
            (tabs.tab_of_workspace("ws-1"), tabs.tab(1).unwrap().open_root.clone()),
            (None, None)
        );
        tabs.set_workspace(0, Some(("ws-2".into(), "/r".into())));
        assert_eq!(tabs.tab(0).unwrap().open_root.as_deref(), Some("/r"));
        assert_eq!(tabs.tab_of_workspace("ws-2"), Some(0));
    }

    #[test]
    fn a_rerooted_tab_stays_where_it_is_with_fresh_panes() {
        let mut tabs = Tabs::new(&plain(&[1]));
        let tree = json!({"type": "split", "id": "split-9", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "pane-4", "cwd": "/w", "name": "Api"},
                         {"type": "leaf", "id": "pane-5", "cwd": "/w/x"}]});
        let tab = Tab {
            title: "Web".into(),
            tree,
            workspace_id: Some("ws-1".into()),
            open_root: Some("/w".into()),
            place: None,
        };
        let opened = tabs.open_saved(tab);
        tabs.select(0);
        let key = tabs.tab_key(1);
        let moved = crate::path_links::remap_tree_cwds(&tabs.tab(1).unwrap().tree, "/w", "/v");
        let (old, new) = tabs.reroot_tab(1, &moved, "/v").unwrap();
        assert_eq!(old, opened);
        assert_eq!(new.len(), 2);
        assert!(new.iter().all(|p| !old.contains(p) && *p != 1));
        let tab = tabs.tab(1).unwrap();
        assert_eq!((tab.title.as_str(), tab.open_root.as_deref()), ("Web", Some("/v")));
        assert_eq!(
            (tabs.tab_key(1), tabs.tab_of_workspace("ws-1"), tabs.active_index()),
            (key, Some(1), 0)
        );
        assert_eq!(tabs.name_of(new[0]), Some("Api"));
        assert_eq!(
            tabs.leaf(new[1]).and_then(|l| l.get("cwd")).and_then(|c| c.as_str()),
            Some("/v/x")
        );
        assert!(tabs.reroot_tab(5, &moved, "/v").is_none());
    }
}
