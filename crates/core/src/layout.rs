//! The layout of panes: tabs, each holding an n-ary layout tree ([`crate::tree`], the very JSON a
//! workspace or `lastLayout` stores), UI-free and `cargo test`-able.
//!
//! The app names a pane by a [`PaneId`]; in the tree it is the leaf `pane-<id>`, the id the shell
//! sees in its environment. Split ids come from the same counter (`split-<n>`). Operations take the
//! focused pane as an explicit argument — focus lives in the app, not here.

use serde_json::{Map, Value, json};

use std::collections::HashSet;

use crate::pane_names::{clamp_pane_name, is_first_name, name_note, pick_name};
use crate::projects::Place;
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
    fn walk(node: &Node, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
        if tree::is_leaf(node) {
            if let Some(id) = pane_of(tree::id_of(node)) {
                out.push((id, area));
            }
            return;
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

/// The fields a leaf takes along when it moves to another tab or window: [`tree::LEAF_META_FIELDS`]
/// without `browser` (a browser pane is not moved this way). `skip_null` leaves out a field that
/// is present but null.
fn carried_meta(leaf: &Node, skip_null: bool) -> Map<String, Value> {
    tree::LEAF_META_FIELDS
        .iter()
        .filter(|key| **key != "browser")
        .filter_map(|key| {
            let value = leaf.get(*key).filter(|v| !(skip_null && v.is_null()))?;
            Some(((*key).to_owned(), value.clone()))
        })
        .collect()
}

/// A plain tab (no workspace) with this title and tree.
fn plain_tab(title: String, tree: Node) -> Tab {
    Tab { title, tree, workspace_id: None, open_root: None, place: None }
}

/// How many closed tabs Alt+T can bring back (`MAX_CLOSED_TABS`).
pub const MAX_CLOSED_TABS: usize = 10;

/// One open tab's identity for state that lives outside its layout tree (for example a pane in
/// its own window). Unlike an index it survives tab reordering. It is process-local and never
/// enters the session format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabKey(u64);

impl TabKey {
    /// The key as a number, for an id that stays while the tab is open.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// The open tabs and which one is active. Pane focus is the app's; these ops take it explicitly.
#[derive(Clone)]
pub struct Tabs {
    tabs: Vec<Tab>,
    keys: Vec<TabKey>,
    next_key: u64,
    active: usize,
    ids: Ids,
    /// The tabs closed last, newest at the end, for Alt+T. Session-only.
    closed: Vec<Tab>,
    /// The panes out in a window of their own ([`Tabs::detach_pane`]), each with the tab it comes
    /// back to: that tab stays open while one is out, also with no pane left in its tree.
    torn_off: Vec<(TabKey, PaneId)>,
    /// The tabs put away (#763): out of the open tabs, their panes running on. Never the active
    /// one. Session-only: a restart shows them open again.
    away: Vec<TabKey>,
    /// The state of the random numbers new pane names are drawn with.
    rng: u64,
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
    /// One tab holding `panes` (ids the app already handed out, each with its picks) in an even
    /// grid; the counter goes on after them. `panes` must not be empty. `seed` makes the names
    /// new panes get (the app passes something random, a test a constant).
    pub fn new(panes: &[(PaneId, PaneLaunch)], seed: u64) -> Tabs {
        let mut ids = Ids::default();
        let leaves: Vec<String> = panes.iter().map(|(p, _)| leaf_id(*p)).collect();
        ids.seed(leaves.iter().map(String::as_str));
        let tree = grid(panes, &mut ids);
        let tab = plain_tab(new_title(0), tree);
        // xorshift must not start at 0, where it stays.
        let mut tabs = Tabs {
            tabs: vec![tab],
            keys: vec![TabKey(1)],
            next_key: 2,
            active: 0,
            ids,
            closed: Vec::new(),
            torn_off: Vec::new(),
            away: Vec::new(),
            rng: seed | 1,
        };
        tabs.name_new();
        tabs
    }

    /// A number in `0..1` (xorshift64*), for [`pick_name`].
    fn random(&mut self) -> f64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Every name a pane of any tab has, the tabs Alt+T can bring back included, so a new name
    /// is unique in the window and stays so after a reopen.
    pub fn used_names(&self) -> HashSet<String> {
        let trees = self.tabs.iter().chain(&self.closed).flat_map(|t| tree::all_leaves(&t.tree));
        trees.filter_map(|l| l.get("name")?.as_str().map(Into::into)).collect()
    }

    /// Names every pane that has none (or an empty one) with a free old German name the first time
    /// it appears; the name stays in its leaf.
    fn name_new(&mut self) {
        let mut used = self.used_names();
        for t in 0..self.tabs.len() {
            let unnamed: Vec<String> = tree::all_leaves(&self.tabs[t].tree)
                .into_iter()
                .filter(|l| l.get("name").and_then(Value::as_str).is_none_or(str::is_empty))
                .map(|l| tree::id_of(l).to_owned())
                .collect();
            for id in unnamed {
                let r = self.random();
                let name = pick_name(&used, || r);
                used.insert(name.clone());
                let patch = Map::from_iter([("name".to_owned(), Value::from(name))]);
                self.tabs[t].tree = tree::set_leaf_meta(&self.tabs[t].tree, &id, &patch);
            }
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
    /// name changes nothing, so a pane is never nameless. True if the leaf changed. A new name is
    /// the user's from now on ([`Tabs::user_named`]); the one it had changes nothing.
    pub fn rename(&mut self, pane: PaneId, typed: &str) -> bool {
        self.rename_by(pane, typed, "user", None)
    }

    /// [`Tabs::rename`] by `by` (#553): `"user"`, `"agent"` or `"title"`, and `sid` the session
    /// an agent gave it in ([`name_note`]). The name the pane has already becomes an agent's or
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

    /// The leaf's note on who named `pane`, while it is about the name the pane has.
    fn name_note_of(&self, pane: PaneId) -> Option<&Value> {
        let leaf = self.leaf(pane)?;
        let note = leaf.get("nameBy")?;
        (note.get("name")?.as_str()? == leaf.get("name")?.as_str()?).then_some(note)
    }

    /// Who named `pane`: `"user"`, `"agent"` or `"title"` ([`Tabs::rename_by`]). `None` without a
    /// note on its name: one from before #553, or given by a rename that knows no note.
    pub fn named_by(&self, pane: PaneId) -> Option<&str> {
        self.name_note_of(pane)?.get("by")?.as_str()
    }

    /// The session `pane`'s agent named it in, where that is known.
    pub fn named_in(&self, pane: PaneId) -> Option<&str> {
        self.name_note_of(pane)?.get("sid")?.as_str()
    }

    /// Whether `pane`'s name is the user's own: typed by them ([`Tabs::rename`]), or, with no note
    /// on it, not the one a new pane gets ([`is_first_name`]). Such a name is replaced only with
    /// their leave (#553).
    pub fn user_named(&self, pane: PaneId) -> bool {
        match self.named_by(pane) {
            Some(by) => by == "user",
            None => self.name_of(pane).is_some_and(|n| !is_first_name(n)),
        }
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

    /// Gives `pane` a session colour (a `#rrggbb` of [`crate::pane_names::SESSION_COLORS`]), or none.
    pub fn set_color(&mut self, pane: PaneId, color: Option<&str>) {
        let value = color.map_or(Value::Null, Value::from);
        self.set_meta(pane, Map::from_iter([("color".to_owned(), value)]));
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

    /// Gives `pane` a shell of its own (a `ShellKind` id), or back to the default.
    pub fn set_shell(&mut self, pane: PaneId, shell: Option<&str>) {
        let value = shell.map_or(Value::Null, Value::from);
        self.set_meta(pane, Map::from_iter([("shell".to_owned(), value)]));
    }

    /// Points `pane` at an SSH target with its tmux session id, or back to local (both gone).
    pub fn set_ssh(&mut self, pane: PaneId, ssh: Option<&Value>, session: Option<&str>) {
        let ssh = ssh.cloned().unwrap_or(Value::Null);
        let session = session.map_or(Value::Null, Value::from);
        self.set_meta(
            pane,
            Map::from_iter([("ssh".to_owned(), ssh), ("sshSession".to_owned(), session)]),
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

    /// Runs `edit` (a setter such as [`Tabs::set_color`]) on `leaf`, a pane's leaf that sits in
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
            away: Vec::new(),
            rng: 1,
        };
        edit(&mut lone);
        lone.tabs.swap_remove(0).tree
    }

    /// `pane`'s name; `None` without one.
    pub fn name_of(&self, pane: PaneId) -> Option<&str> {
        self.leaf(pane)?.get("name")?.as_str().filter(|n| !n.is_empty())
    }

    /// `pane`'s session colour as its leaf stores it; `None` without one.
    pub fn color_of(&self, pane: PaneId) -> Option<&str> {
        self.leaf(pane)?.get("color")?.as_str().filter(|c| !c.is_empty())
    }

    /// The tabs of a saved session ([`crate::session::restore`]), `active` selected. A leaf this
    /// app cannot name (no `pane-<n>` id, or one seen before) gets a fresh id, a pane without a
    /// name a name; the counter goes on after every id kept. `None` without a tab.
    pub fn from_session(tabs: Vec<Tab>, active: usize, seed: u64) -> Option<Tabs> {
        if tabs.is_empty() {
            return None;
        }
        let mut out = Tabs {
            tabs: Vec::new(),
            keys: Vec::new(),
            next_key: 1,
            active: 0,
            ids: Ids::default(),
            closed: Vec::new(),
            torn_off: Vec::new(),
            away: Vec::new(),
            rng: seed | 1,
        };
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
        out.name_new();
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
                || self.torn_off.iter().any(|&(_, q)| q == p)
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

    /// Tab `index`'s name where the app shows it (#976): a plain tab that still has the title a new
    /// tab gets ([`is_new_title`]) and holds one pane is named as that pane is, once someone (the
    /// user, its agent, its session's title) gave it a name of its own; otherwise its title. The
    /// stored title stays as it is.
    pub fn shown_title(&self, index: usize) -> &str {
        let Some(tab) = self.tabs.get(index) else { return "" };
        if tab.workspace_id.is_some() || !is_new_title(&tab.title) {
            return &tab.title;
        }
        let [pane] = panes(&tab.tree)[..] else { return &tab.title };
        match self.name_of(pane) {
            Some(name) if self.named_by(pane).is_some() || !is_first_name(name) => name,
            _ => &tab.title,
        }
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

    /// Fills the active tab after its last pane was detached. False when it is not empty.
    pub fn fill_active(&mut self, pane: PaneId, launch: &PaneLaunch) -> bool {
        if self.tabs.get(self.active).is_none_or(|tab| !panes(&tab.tree).is_empty()) {
            return false;
        }
        let leaf = tree::create_leaf(&leaf_id(pane), cwd_of(launch).as_deref());
        self.tabs[self.active].tree =
            tree::set_leaf_meta(&leaf, &leaf_id(pane), &launch.leaf_meta());
        self.name_new();
        true
    }

    /// Opens `tab` as a new tab and makes it active.
    fn open_tab_as(&mut self, tab: Tab) {
        let key = self.new_key();
        self.tabs.push(tab);
        self.keys.push(key);
        self.active = self.tabs.len() - 1;
        self.name_new();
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
        panes(&self.tabs[index].tree).is_empty() && self.torn_off.iter().all(|&(k, _)| k != key)
    }

    /// `pane`, out in a window of its own, ended there without coming back to its tab.
    pub fn forget_torn_off(&mut self, pane: PaneId) {
        self.torn_off.retain(|&(_, p)| p != pane);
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

    /// The next open tab of those `among` takes, past the put-away ones (#763).
    pub fn next(&mut self, among: impl Fn(usize) -> bool) {
        self.step(1, among);
    }

    pub fn prev(&mut self, among: impl Fn(usize) -> bool) {
        self.step(self.tabs.len().saturating_sub(1), among);
    }

    /// Moves `by` tabs on, wrapping, to the first one that `among` takes and that is not put away.
    /// Nothing moves without one.
    fn step(&mut self, by: usize, among: impl Fn(usize) -> bool) {
        let n = self.tabs.len();
        let mut on = (1..=n).map(|i| (self.active + by * i) % n);
        let next = on.find(|&i| among(i) && !self.is_away(i));
        if let Some(next) = next {
            self.active = next;
        }
    }

    /// Puts tab `index` away (#763): it leaves the open tabs, its panes run on. The active one
    /// hands over to the nearest open tab. False, with nothing changed, for the last open tab, one
    /// put away already or one out of range.
    pub fn put_away(&mut self, index: usize) -> bool {
        if !self.can_put_away(index) {
            return false;
        }
        self.away.push(self.keys[index]);
        if index == self.active {
            self.active = self.nearest_open(index).unwrap_or(index);
        }
        true
    }

    /// Whether tab `index` is open and not the last open one: what [`Tabs::put_away`] takes.
    pub fn can_put_away(&self, index: usize) -> bool {
        index < self.tabs.len() && !self.is_away(index) && self.tabs.len() - self.away.len() > 1
    }

    /// Whether tab `index` is put away.
    pub fn is_away(&self, index: usize) -> bool {
        self.keys.get(index).is_some_and(|key| self.away.contains(key))
    }

    /// Tab `index` among the open tabs again, as it was; the tab on screen stays. False when it
    /// was not put away.
    pub fn bring_back(&mut self, index: usize) -> bool {
        let Some(key) = self.keys.get(index) else { return false };
        let before = self.away.len();
        self.away.retain(|k| k != key);
        self.away.len() < before
    }

    /// The open tab nearest after `index`, else before it.
    fn nearest_open(&self, index: usize) -> Option<usize> {
        (index + 1..self.tabs.len()).chain((0..index).rev()).find(|&i| !self.is_away(i))
    }

    /// Every tab's tree, in tab order.
    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.tabs.iter().map(|t| &t.tree)
    }

    /// Makes tab `index` active, back among the open tabs if it was put away; out of range
    /// changes nothing.
    pub fn select(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
            self.bring_back(index);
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
        let detached =
            crate::tearoff::detach(&self.tabs[index].tree, &leaf_id(active), &leaf_id(pane), root)?;
        self.tabs[index].tree =
            detached.rest.as_ref().map_or(Value::Null, |(tree, _)| tree.clone());
        self.torn_off.push((key, pane));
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
        // Back where the user sees it: its tab, put away, comes back too.
        self.bring_back(index);
        self.name_new();
        Some(id)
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
        *self.active_tree_mut() = tree::set_leaf_meta(&next, &new_leaf, &launch.leaf_meta());
        self.name_new();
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
    /// (Home shows). A tab that goes this way is not one Alt+T brings back: its last shell ended,
    /// nobody closed it.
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
            self.closed.push(tab.clone());
            if self.closed.len() > MAX_CLOSED_TABS {
                self.closed.remove(0);
            }
        }
        self.remove_tab(index);
        panes
    }

    /// Whether Alt+T has a tab to bring back.
    pub fn has_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Opens the tab closed last again, active, with its title and layout (names, folders and sizes
    /// with it). Its shells are gone, so the app starts one for each pane returned. A pane id that
    /// is in use again by now gets a fresh one. A workspace lives in one tab: one that is open
    /// again by now (from the sidebar) is selected instead, with no pane to start.
    pub fn reopen(&mut self) -> Option<Vec<PaneId>> {
        let tab = self.closed.pop()?;
        if let Some(open) = tab.workspace_id.as_deref().and_then(|id| self.tab_of_workspace(id)) {
            self.select(open);
            return Some(Vec::new());
        }
        let tree = self.adopt(&tab.tree);
        let panes = panes(&tree);
        self.open_tab_as(Tab { tree, ..tab });
        Some(panes)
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
    /// id. The counter moves past the ids it keeps, so later ids never meet them.
    fn adopt(&mut self, tree: &Node) -> Node {
        let open = self.tabs.iter().flat_map(|t| panes(&t.tree));
        let mut taken: Vec<PaneId> = open.chain(self.torn_off.iter().map(|&(_, p)| p)).collect();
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
        self.torn_off.retain(|&(k, _)| k != key);
        self.away.retain(|&k| k != key);
        // The active tab keeps being active when one before it goes.
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        // Never a put-away one: the nearest open tab, or with none left this one comes back.
        if self.is_away(self.active) {
            match self.nearest_open(self.active) {
                Some(open) => self.active = open,
                None => {
                    self.bring_back(self.active);
                }
            }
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
        let cwd = leaf.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty());
        let split_id = self.ids.next("split");
        let tree = &self.tabs[to].tree;
        let next = tree::split_leaf(tree, &leaf_id(beside), Dir::Row, &split_id, &id, cwd);
        // `setLeafMeta(…, {name, color, accountId, ssh, startCommand, shell, sshSession,
        // fontSize})`: what the leaf does not carry is left out.
        let patch = carried_meta(&leaf, true);
        self.tabs[to].tree = tree::set_leaf_meta(&next, &id, &patch);
        self.select(to);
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

    /// #976: a plain tab of one pane is shown by its pane's name once someone named that pane,
    /// and by its title while it has the name a new pane gets, holds more panes, was titled by
    /// the user or shows a saved workspace. The stored title stays.
    #[test]
    fn a_tab_of_one_named_pane_shows_the_pane_s_name() {
        let mut tabs = Tabs::new(&plain(&[1]), 7);
        // A first name, as a new pane gets: the tab's title.
        assert!(is_first_name(tabs.name_of(1).unwrap()));
        assert_eq!(tabs.shown_title(0), "Tab 1");
        // Named by its agent, its session's title, the user: that name, and the next one.
        assert!(tabs.rename_by(1, "Fix login", "agent", Some("s1")));
        assert_eq!(tabs.shown_title(0), "Fix login");
        assert!(tabs.rename_by(1, "Login flow", "title", None));
        assert_eq!(tabs.shown_title(0), "Login flow");
        assert!(tabs.rename(1, "Mine"));
        assert_eq!(tabs.shown_title(0), "Mine");
        // The user named the pane a first name: theirs all the same.
        assert!(tabs.rename(1, "Gustav"));
        assert_eq!(tabs.shown_title(0), "Gustav");
        assert_eq!(tabs.title(0), "Tab 1", "the stored title stays");
        // Several panes: the title.
        assert!(tabs.split(1, Dir::Row, 2, &none()));
        assert_eq!(tabs.shown_title(0), "Tab 1");
        // A tab the user renamed keeps its title.
        tabs.open_tab(3, &none());
        assert!(tabs.rename(3, "Agent"));
        assert_eq!(tabs.shown_title(1), "Agent");
        assert!(tabs.rename_tab(1, "Backend"));
        assert_eq!(tabs.shown_title(1), "Backend");
        // A saved workspace's tab keeps its title.
        tabs.open_tab(4, &none());
        assert!(tabs.rename(4, "Worker"));
        tabs.set_workspace(2, Some(("ws1".into(), "/w".into())));
        assert_eq!(tabs.shown_title(2), "Tab 3");
        assert_eq!(tabs.shown_title(9), "");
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
        let mut tabs = Tabs::new(&plain(&[1]), 7);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 7);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 7);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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

        let mut tabs = Tabs::new(&plain(&[1, 2, 3]), 0);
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
            let tabs = Tabs::new(&plain(&panes_in), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        // One row evens out: eleven fit, the twelfth would get less than a twelfth.
        for p in 2..=12 {
            assert!(tabs.split(1, Dir::Row, p, &none()), "pane {p} refused");
        }
        assert!(!tabs.split(1, Dir::Row, 13, &none()), "a sliver");
        assert_eq!(panes(tabs.active()).len(), 12);
        // Alternating splits halve the last pane each time, until it would be too small.
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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

    /// The keys go through the tabs of one place; a tab keeps its place wherever it moves, and
    /// when it is closed and opened again.
    #[test]
    fn next_and_previous_tab_stay_in_the_place_and_a_tab_keeps_its_own() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert_eq!(tabs.close_tab(0), [1]);
        assert_eq!(panes(tabs.active()), [2]);

        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert!(tabs.close_pane(1));
        assert_eq!(panes(tabs.active()), [2]);
    }

    #[test]
    fn closing_the_active_last_tab_selects_the_one_before() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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

    /// #763: a put-away tab leaves the open tabs with its panes and layout, the cycle passes it
    /// by, and picking it brings it back as it was.
    #[test]
    fn a_put_away_tab_keeps_its_panes_and_comes_back_as_it_was() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.split(1, Dir::Row, 2, &none());
        tabs.open_tab(3, &none());
        tabs.open_tab(4, &none());
        tabs.select(0);
        let before = tabs.tab(0).cloned();
        assert!(tabs.put_away(0));
        assert!(tabs.is_away(0) && !tabs.put_away(0));
        // The nearest open tab takes over the screen; the panes stay in theirs.
        assert_eq!(tabs.active_index(), 1);
        assert_eq!((tabs.tab_of(1), tabs.tab_of(2)), (Some(0), Some(0)));
        tabs.next(|_| true);
        tabs.next(|_| true);
        assert_eq!(tabs.active_index(), 1, "the cycle went through the put-away tab");
        tabs.prev(|_| true);
        assert_eq!(tabs.active_index(), 2);
        // The last open tab stays open.
        assert!(tabs.put_away(1));
        assert!(!tabs.put_away(2));
        assert_eq!(tabs.active_index(), 2);
        // The mark goes with the tab when the tabs move.
        tabs.move_tab(0, 1);
        assert!(tabs.is_away(1) && tabs.is_away(0));
        tabs.move_tab(1, 0);
        tabs.select(0);
        assert!(!tabs.is_away(0));
        assert_eq!(tabs.tab(0).cloned(), before);
        // Back by itself (its agent needs the user): the tab on screen stays.
        assert!(tabs.bring_back(1));
        assert!(!tabs.bring_back(1));
        assert_eq!(tabs.active_index(), 0);
    }

    /// #763: the screen never shows a put-away tab: closing the open ones hands over to the
    /// nearest open tab, and with none left a put-away one comes back.
    #[test]
    fn closing_the_last_open_tab_brings_a_put_away_one_back() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        tabs.select(1);
        assert!(tabs.put_away(0));
        assert_eq!(tabs.close_tab(1), [2]);
        assert_eq!((panes(tabs.active()), tabs.is_away(0)), (vec![3], true));
        assert_eq!(tabs.close_tab(1), [3]);
        assert_eq!((tabs.active_index(), tabs.is_away(0)), (0, false));
    }

    #[test]
    fn tabs_are_titled_by_their_place() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
            let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        tabs.set_browser(2, json!({"url": "http://localhost:5173/"}));
        let (key, detached) = tabs.detach_pane(1, 2, "/root").unwrap();
        assert_eq!(panes(tabs.active()), [2]);
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(1));
        assert_eq!(panes(tabs.active()).len(), 2);
        assert!(crate::browser_pane::is_browser_leaf(tabs.leaf(2).unwrap()));
    }

    #[test]
    fn a_split_beside_a_pane_in_another_tab_leaves_the_tab_on_screen() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        assert_eq!(tabs.active_index(), 1);
        assert!(tabs.split_beside(1, Dir::Row, 3, &none()));
        assert_eq!(tabs.active_index(), 1, "the tab on screen stays");
        assert_eq!(panes(&tabs.tab(0).unwrap().tree), [1, 3]);
        assert_eq!(panes(tabs.active()), [2]);
        assert!(!tabs.split_beside(9, Dir::Row, 4, &none()), "no tab holds it");
        assert_eq!(tabs.active_index(), 1);
    }

    #[test]
    fn a_detached_pane_returns_beside_the_tabs_live_selection() {
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        tabs.open_tab(3, &none());
        let (key, detached) = tabs.detach_pane(2, 1, "/root").unwrap();
        tabs.close_pane(1);
        assert_eq!(tabs.attach_pane(key, None, &detached.leaf), Some(2), "no tab to come back to");
    }

    /// The same through a move (a header dropped on another tab's row), and a tab whose pane out
    /// ended there goes with its last docked pane after all.
    #[test]
    fn a_tab_with_a_pane_out_stays_through_a_move_and_goes_once_none_is_out() {
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        let (_, detached) = tabs.detach_pane(2, 1, "/root").unwrap();
        let leaf = Tabs::edit_lone(&detached.leaf, |t| {
            t.set_color(2, Some("#5fa3a3"));
            t.set_account(2, Some("acc1"));
        });
        assert_eq!(leaf["color"], "#5fa3a3");
        assert_eq!(leaf["accountId"], "acc1");
        assert_eq!(tree::id_of(&leaf), tree::id_of(&detached.leaf));
        // The tab it came from has not seen it.
        assert_eq!(tabs.color_of(2), None);
    }

    /// A saved tab whose leaf carries the id of a pane out in its window gets a fresh id: the
    /// app keys a pane's shell by its id, so a shared one would end the window's shell.
    #[test]
    fn a_saved_tab_never_takes_the_id_of_a_pane_out_in_its_window() {
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        let tree = tree::create_leaf("pane-07", None);
        let started = tabs.open_saved(plain_tab("T".into(), tree));
        assert_eq!(started.len(), 1);
        assert!(tabs.leaf(started[0]).is_some(), "pane {} has no leaf", started[0]);
    }

    #[test]
    fn a_closed_tab_comes_back_with_its_layout_newest_first() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
    fn a_reopened_tab_never_shares_a_pane_id() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        let tree = json!({"type": "split", "id": "split-40", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "placeholder", "name": "Anna"},
                         {"type": "leaf", "id": "pane-30"}]});
        tabs.closed.push(plain_tab("T".into(), tree));
        assert_eq!(tabs.reopen(), Some(vec![41, 30]));
        assert_eq!(tree::find_leaf(tabs.active(), "pane-41").unwrap()["name"], "Anna");
        assert_eq!(tabs.next_pane_id(), 42);
    }

    #[test]
    fn at_most_ten_closed_tabs_are_kept() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        for p in 2..=13 {
            tabs.open_tab(p, &none());
        }
        for _ in 0..12 {
            tabs.close_tab(0);
        }
        let mut back = Vec::new();
        while let Some(p) = tabs.reopen() {
            back.extend(p);
        }
        assert_eq!(back, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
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
            mcp_servers: None,
        };
        let mut tabs = Tabs::new(&[(1, own.clone())], 0);
        // The name comes last: it is added after the leaf is made.
        let name = tabs.name_of(1).unwrap().to_owned();
        assert_eq!(
            tabs.active(),
            &json!({"type": "leaf", "id": "pane-1", "cwd": "C:\\x", "accountId": "acc-1",
                "ssh": {"kind": "config-host", "host": "box"}, "sshSession": "abcd1234",
                "startCommand": "ls", "shell": "cmd", "name": name})
        );
        // A split takes the folder, the account and the shell, not the command.
        assert!(tabs.split(1, Dir::Row, 2, &own.split()));
        let name = tabs.name_of(2).unwrap().to_owned();
        let want = json!({"type": "leaf", "id": "pane-2", "cwd": "C:\\x", "accountId": "acc-1",
            "shell": "cmd", "name": name});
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
        let name = tabs.name_of(3).unwrap().to_owned();
        assert_eq!(tabs.leaf(3), Some(&json!({"type": "leaf", "id": "pane-3", "name": name})));
        // A session id made later is appended.
        tabs.set_ssh_session(3, "s9");
        let keys: Vec<&String> = tabs.leaf(3).unwrap().as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "name", "sshSession"]);
        tabs.set_meta(3, Map::from_iter([("sshSession".to_owned(), Value::Null)]));
        // A target switch sets both, and back to local takes both off.
        let target = json!({"kind": "config-host", "host": "box"});
        tabs.set_ssh(3, Some(&target), Some("s1"));
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(3).unwrap()).ssh, Some(target));
        tabs.set_ssh(3, None, None);
        let leaf = tabs.leaf(3).unwrap();
        assert!(leaf.get("ssh").is_none() && leaf.get("sshSession").is_none());
        // And back out, as a reopen starts them.
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(1).unwrap()), own);
        assert_eq!(PaneLaunch::of_leaf(tabs.leaf(2).unwrap()), own.split());
        assert_eq!(
            PaneLaunch::of_leaf(&json!({"shell": "", "startCommand": "  ", "cwd": 3})),
            none()
        );
        // A grid of several keeps each pane's own.
        let tabs = Tabs::new(&[(1, own.clone()), (2, none()), (3, own.split())], 0);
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
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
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

    #[test]
    fn every_new_pane_gets_a_name_no_other_pane_has() {
        let mut tabs = Tabs::new(&plain(&[1, 2, 3, 4]), 7);
        let p = tabs.next_pane_id();
        tabs.split(1, Dir::Column, p, &none());
        let q = tabs.next_pane_id();
        tabs.open_tab(q, &none());
        let names: Vec<&str> =
            [1, 2, 3, 4, p, q].iter().map(|&x| tabs.name_of(x).unwrap()).collect();
        let unique: HashSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), 6, "{names:?}");
        assert!(names.iter().all(|n| crate::pane_names::PANE_NAMES.contains(n)), "{names:?}");
        // Another seed, other names: they are drawn, not handed out in list order.
        let other = Tabs::new(&plain(&[1, 2, 3, 4]), 8);
        let theirs: Vec<&str> = (1..=4).map(|x| other.name_of(x).unwrap()).collect();
        assert_ne!(theirs, names[..4]);
        // A reopened tab keeps its names; a tree without them gets some.
        let kept = tabs.name_of(q).unwrap().to_owned();
        tabs.close_tab(1);
        assert_eq!(tabs.reopen(), Some(vec![q]));
        assert_eq!(tabs.name_of(q), Some(kept.as_str()));
        let before: HashSet<String> = tabs.used_names();
        tabs.closed
            .push(plain_tab("T".into(), json!({"type": "leaf", "id": "pane-90", "name": ""})));
        tabs.reopen();
        let got = tabs.name_of(90).unwrap();
        assert!(crate::pane_names::PANE_NAMES.contains(&got) && !before.contains(got), "{got}");
    }

    #[test]
    fn a_closed_tabs_names_stay_taken_until_it_comes_back() {
        let mut tabs = Tabs::new(&plain(&[1]), 3);
        tabs.open_tab(2, &none());
        let gone = tabs.name_of(2).unwrap().to_owned();
        tabs.close_tab(1);
        assert!(tabs.used_names().contains(&gone));
        // Every free name is drawn by new panes; none of them is the closed tab's.
        // In tabs of their own: one row of them would refuse a split long before (#1187).
        for p in 3..70 {
            tabs.open_tab(p, &none());
            assert_ne!(tabs.name_of(p), Some(gone.as_str()));
        }
        tabs.reopen();
        assert_eq!(tabs.name_of(2), Some(gone.as_str()));
    }

    #[test]
    fn rename_and_colour_patch_the_leaf_wherever_it_is() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        // Whose a name is (#553): a typed one the user's, a first name nobody's, and one an
        // agent or the session's title gave says so until the user types a name.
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
        tabs.set_color(1, Some("#5fa3a3"));
        assert_eq!(tabs.color_of(1), Some("#5fa3a3"));
        assert_eq!(tabs.color_of(2), None);
        tabs.set_color(1, None);
        assert_eq!(tabs.color_of(1), None);
        assert!(tabs.leaf(1).unwrap().get("color").is_none());
    }

    #[test]
    fn a_pane_moves_to_an_edge_of_another() {
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        assert!(tabs.move_to_edge(2, 1, Edge::Top));
        let r = rects(tabs.active(), AREA);
        // 2 above 1, each the full width.
        assert_eq!(panes(tabs.active()), [2, 1]);
        assert!(close(r[0].1.h, 50.0) && close(r[0].1.w, 100.0), "{r:?}");
        assert!(!tabs.move_to_edge(1, 1, Edge::Left));
        assert!(!tabs.move_to_edge(1, 9, Edge::Left));
        // Names travel with the leaf.
        let name = tabs.name_of(2).unwrap().to_owned();
        tabs.move_to_edge(2, 1, Edge::Right);
        assert_eq!(tabs.name_of(2), Some(name.as_str()));
    }

    #[test]
    fn a_pane_moves_to_another_tab_with_what_it_carries() {
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        tabs.open_tab(3, &none());
        tabs.set_color(1, Some("#5fa3a3"));
        let name = tabs.name_of(1).unwrap().to_owned();
        // Into tab 1, beside 3: the active tab becomes tab 1, pane 1 to the right of 3.
        assert!(tabs.move_pane(1, 1, 3));
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(panes(tabs.active()), [3, 1]);
        assert_eq!(panes(tabs.iter().next().unwrap()), [2]);
        assert_eq!(tabs.name_of(1), Some(name.as_str()));
        assert_eq!(tabs.color_of(1), Some("#5fa3a3"));
        assert_eq!(tree::find_leaf(tabs.active(), "pane-1").unwrap()["color"], "#5fa3a3");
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

    /// #940: a block pane moved to another tab still shows its block.
    #[test]
    fn a_block_pane_moves_with_its_block() {
        use crate::window_layout::{Block, pane_block};
        let mut tabs = Tabs::new(&plain(&[1, 2]), 0);
        tabs.open_tab(3, &none());
        tabs.set_block(1, Block::Files);
        assert!(tabs.move_pane(1, 1, 3));
        let leaf = tree::find_leaf(tabs.active(), "pane-1").unwrap();
        assert_eq!(pane_block(leaf), Some(Block::Files));
    }

    #[test]
    fn a_moved_leaf_keeps_what_it_carries_in_order() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        let leaf = json!({"type": "leaf", "id": "pane-1", "cwd": "C:\\x", "agentSession": "s",
            "shell": "cmd", "name": "Otto", "fontSize": 15, "color": "#9a9a9a"});
        tabs.tabs[0].tree = json!({"type": "split", "id": "split-9", "direction": "column",
            "sizes": [0.5, 0.5], "children": [leaf, {"type": "leaf", "id": "pane-5", "name": "Emil"}]});
        assert!(tabs.move_pane(1, 1, 2));
        // createLeaf(id, cwd), then the carried fields in setLeafMeta's order; the rest stays behind.
        let moved = tabs.leaf(1).unwrap();
        let keys: Vec<&String> = moved.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "cwd", "name", "color", "fontSize", "shell"]);
        // The tab it left is a single leaf again.
        assert_eq!(
            tabs.iter().next().unwrap(),
            &json!({"type": "leaf", "id": "pane-5", "name": "Emil"})
        );
        // An earlier tab that empties shifts the target's index.
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        tabs.open_tab(2, &none());
        tabs.open_tab(3, &none());
        assert!(tabs.move_pane(1, 2, 3));
        assert_eq!(tabs.count(), 2);
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(panes(tabs.active()), [3, 1]);
    }

    #[test]
    fn a_tab_is_renamed_to_the_trimmed_title() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
                "children": [{"type": "leaf", "id": "pane-5", "cwd": "/w", "name": "Otto"},
                             {"type": "leaf", "id": "pane-6", "cwd": "/w/x", "name": "Emil",
                              "color": "#5fa3a3"}]}),
            workspace_id: Some("ws-1".into()),
            open_root: Some("/w".into()),
            place: None,
        };
        let plain =
            plain_tab("Tab 2".into(), json!({"type": "leaf", "id": "pane-9", "name": "Hugo"}));
        let saved = vec![ws_tab.clone(), plain.clone()];
        let tabs = Tabs::from_session(saved.clone(), 1, 0).unwrap();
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
        assert_eq!(Tabs::from_session(saved, 9, 0).unwrap().active_index(), 1);
        assert!(Tabs::from_session(Vec::new(), 0, 0).is_none());
    }

    #[test]
    fn a_session_with_odd_or_twice_used_ids_gets_fresh_ones_and_names() {
        let a = plain_tab("A".into(), json!({"type": "leaf", "id": "pane-3"}));
        let b = plain_tab(
            "B".into(),
            json!({"type": "split", "id": "s", "direction": "row",
            "sizes": [0.5, 0.5], "children": [{"type": "leaf", "id": "pane-3", "name": "Kurt"},
                                              {"type": "leaf", "id": "x"}]}),
        );
        let tabs = Tabs::from_session(vec![a, b], 0, 0).unwrap();
        let all: Vec<PaneId> = tabs.iter().flat_map(panes).collect();
        assert_eq!(all, [3, 4, 5]);
        assert_eq!(tabs.name_of(4), Some("Kurt"));
        assert!(tabs.name_of(3).is_some() && tabs.name_of(5).is_some());
        let names: HashSet<String> = tabs.used_names();
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn a_grid_opens_with_its_cells_picks() {
        let mut tabs = Tabs::new(&plain(&[1]), 0);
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        let tree = json!({"type": "split", "id": "split-9", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "pane-1", "cwd": "/w", "name": "Otto"},
                         {"type": "leaf", "id": "pane-7", "cwd": "/w/x"}]});
        let link = (Some("ws-1".to_string()), Some("/w".to_string()));
        let tab =
            Tab { title: "Web".into(), tree, workspace_id: link.0, open_root: link.1, place: None };
        // pane-1 is open already: that leaf gets a fresh id, its name stays.
        let opened = tabs.open_saved(tab);
        assert_eq!(opened, [10, 7]);
        assert_eq!((tabs.active_index(), tabs.title(1)), (1, "Web"));
        assert_eq!(tabs.name_of(10), Some("Otto"));
        assert!(tabs.name_of(7).is_some());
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
        let mut tabs = Tabs::new(&plain(&[1]), 0);
        let tree = json!({"type": "split", "id": "split-9", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "pane-4", "cwd": "/w", "name": "Otto"},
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
        assert_eq!(tabs.name_of(new[0]), Some("Otto"));
        assert_eq!(
            tabs.leaf(new[1]).and_then(|l| l.get("cwd")).and_then(|c| c.as_str()),
            Some("/v/x")
        );
        assert!(tabs.reroot_tab(5, &moved, "/v").is_none());
    }
}
