//! The layout tree, on the very JSON a workspace or a session snapshot stores. A node is a JSON
//! object, kept in its key order, and every operation changes it as JavaScript would: a spread
//! (`{...node, sizes}`) replaces a key where it stands and appends a new one, `delete` closes the
//! gap. Fields this app does not know yet (`ssh`, `browser`, `agentSession`) travel along
//! untouched, so a tree written back differs only in what changed.
//!
//! Every operation but [`normalize_tree`] expects a tree `normalize_tree` has been through: every
//! split with a `children` array and as many finite `sizes`.

use serde_json::{Map, Value, json};

use crate::js::js_truthy;

/// A layout node: `{"type": "leaf", "id", ...}` or
/// `{"type": "split", "id", "direction", "children", "sizes"}`.
pub type Node = Value;

/// The axis of a split: `row` lays its children out side by side, `column` stacks them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Row,
    Column,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Row => "row",
            Direction::Column => "column",
        }
    }

    /// The direction a node names; `None` for anything but `row` and `column`.
    pub fn of(node: &Node) -> Option<Direction> {
        match node.get("direction").and_then(Value::as_str) {
            Some("row") => Some(Direction::Row),
            Some("column") => Some(Direction::Column),
            _ => None,
        }
    }
}

/// A side of a pane, to drop another pane onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    /// The way a split runs that puts something at this side, and whether that comes first in it.
    fn split(self) -> (Direction, bool) {
        let direction = match self {
            Edge::Left | Edge::Right => Direction::Row,
            Edge::Top | Edge::Bottom => Direction::Column,
        };
        (direction, matches!(self, Edge::Left | Edge::Top))
    }
}

pub fn is_leaf(node: &Node) -> bool {
    node.get("type").and_then(Value::as_str) == Some("leaf")
}

pub fn is_split(node: &Node) -> bool {
    node.get("type").and_then(Value::as_str) == Some("split")
}

/// A node's `id`; `""` for one without a string id.
pub fn id_of(node: &Node) -> &str {
    node.get("id").and_then(Value::as_str).unwrap_or_default()
}

fn has_id(node: &Node, id: &str) -> bool {
    node.get("id").and_then(Value::as_str) == Some(id)
}

fn is_leaf_with(node: &Node, id: &str) -> bool {
    is_leaf(node) && has_id(node, id)
}

/// A split's children; none for a leaf or a split without a `children` array.
pub fn children(node: &Node) -> &[Node] {
    node.get("children").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// A split's sizes as numbers: anything that is not one reads as NaN, which every rule below
/// treats as unusable (as JavaScript's `Number.isFinite` does).
pub fn sizes(node: &Node) -> Vec<f64> {
    let raw = node.get("sizes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    raw.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect()
}

fn size_at(node: &Node, i: usize) -> f64 {
    node.get("sizes").and_then(|s| s.get(i)).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

fn object(node: &Node) -> Map<String, Value> {
    node.as_object().cloned().unwrap_or_default()
}

/// `{...node, key: value, ...}`: each key replaced where it stands, a new one appended.
fn spread(node: &Node, fields: impl IntoIterator<Item = (&'static str, Value)>) -> Node {
    let mut out = object(node);
    for (key, value) in fields {
        out.insert(key.into(), value);
    }
    Value::Object(out)
}

fn numbers(sizes: &[f64]) -> Value {
    // A non-finite size becomes `null`, as JSON.stringify writes it; it reads back as NaN.
    Value::Array(sizes.iter().map(|&s| Value::from(s)).collect())
}

fn even(n: usize) -> Vec<f64> {
    vec![1.0 / n as f64; n]
}

/// Sizes that sum to 1, or an even split when any of them is not a finite, positive number (a
/// hand-edited config can carry a string or `null`, a legacy ratio of 1.5 makes a negative one).
/// Two sizes near `f64::MAX` sum to infinity and come out as `[0, 0]`.
fn normalize(sizes: &[f64]) -> Vec<f64> {
    let sum = sizes.iter().fold(0.0, |a, b| a + b);
    if sizes.iter().any(|x| !x.is_finite() || *x <= 0.0) || sum <= 0.0 {
        return even(sizes.len());
    }
    sizes.iter().map(|x| x / sum).collect()
}

/// JavaScript's `===` between two `direction` fields, absent ones included (`undefined ===
/// undefined`). Objects and arrays are never equal: `===` compares those by reference.
fn same_direction(a: &Node, b: &Node) -> bool {
    match (a.get("direction"), b.get("direction")) {
        (None, None) => true,
        (Some(Value::Array(_) | Value::Object(_)), _)
        | (_, Some(Value::Array(_) | Value::Object(_))) => false,
        (a, b) => a == b,
    }
}

/// Merges every direct child split of the same direction into `split`, so splits that run the
/// same way stay one flat row or column.
fn flatten(split: Node) -> Node {
    let mut kids = Vec::new();
    let mut shares = Vec::new();
    for (i, child) in children(&split).iter().enumerate() {
        if is_split(child) && same_direction(child, &split) {
            for (j, grandchild) in children(child).iter().enumerate() {
                kids.push(grandchild.clone());
                shares.push(size_at(&split, i) * size_at(child, j));
            }
        } else {
            kids.push(child.clone());
            shares.push(size_at(&split, i));
        }
    }
    spread(&split, [("children", Value::Array(kids)), ("sizes", numbers(&normalize(&shares)))])
}

/// A new leaf, with a folder or without.
pub fn create_leaf(id: &str, cwd: Option<&str>) -> Node {
    match cwd {
        Some(cwd) => json!({"type": "leaf", "id": id, "cwd": cwd}),
        None => json!({"type": "leaf", "id": id}),
    }
}

/// Splits leaf `target` along `direction`: the new leaf comes right after it. Inside a split of
/// the same direction it joins as a flat sibling and the row evens out; otherwise the leaf is
/// wrapped in a new 50/50 split `new_split_id`.
pub fn split_leaf(
    tree: &Node,
    target: &str,
    direction: Direction,
    new_split_id: &str,
    new_leaf_id: &str,
    new_cwd: Option<&str>,
) -> Node {
    if is_split(tree) {
        let kids = children(tree);
        let at = kids.iter().position(|c| is_leaf_with(c, target));
        if let Some(at) =
            at.filter(|_| tree.get("direction").and_then(Value::as_str) == Some(direction.as_str()))
        {
            let mut kids = kids.to_vec();
            kids.insert(at + 1, create_leaf(new_leaf_id, new_cwd));
            let sizes = numbers(&even(kids.len()));
            return spread(tree, [("children", Value::Array(kids)), ("sizes", sizes)]);
        }
        let kids = kids
            .iter()
            .map(|c| split_leaf(c, target, direction, new_split_id, new_leaf_id, new_cwd))
            .collect();
        return spread(tree, [("children", Value::Array(kids))]);
    }
    if !has_id(tree, target) {
        return tree.clone();
    }
    json!({
        "type": "split",
        "id": new_split_id,
        "direction": direction.as_str(),
        "children": [tree, create_leaf(new_leaf_id, new_cwd)],
        "sizes": [0.5, 0.5],
    })
}

/// How much of the whole tree leaf `target` gets along `direction` (1.0: all of it), as its
/// splits' sizes share it out; `None` without that leaf. A size that is no number counts as 0.
pub fn leaf_share(tree: &Node, target: &str, direction: Direction) -> Option<f64> {
    if !is_split(tree) {
        return has_id(tree, target).then_some(1.0);
    }
    let along = tree.get("direction").and_then(Value::as_str) == Some(direction.as_str());
    let total: f64 = sizes(tree).iter().filter(|s| s.is_finite()).sum();
    children(tree).iter().enumerate().find_map(|(i, kid)| {
        let inner = leaf_share(kid, target, direction)?;
        let size = size_at(tree, i);
        let part = match along {
            false => 1.0,
            true if size.is_finite() && total > 0.0 => size / total,
            true => 0.0,
        };
        Some(part * inner)
    })
}

/// The tree without leaf `target`; `None` when nothing is left. A split left with one child is
/// replaced by it, and the parent flattens again.
pub fn close_leaf(tree: &Node, target: &str) -> Option<Node> {
    retain_leaves(tree, &mut |leaf: &Node| !has_id(leaf, target))
}

/// The tree with only its first `max` leaves, in leaf order, as closing the others leaves it.
pub fn first_leaves(tree: &Node, max: usize) -> Option<Node> {
    let mut left = max;
    retain_leaves(tree, &mut |_: &Node| {
        let keep = left > 0;
        left = left.saturating_sub(1);
        keep
    })
}

/// The tree with the leaves `keep` takes, asked in leaf order; `None` when none is left.
fn retain_leaves(tree: &Node, keep: &mut impl FnMut(&Node) -> bool) -> Option<Node> {
    if is_leaf(tree) {
        return keep(tree).then(|| tree.clone());
    }
    let mut kids = Vec::new();
    let mut shares = Vec::new();
    for (i, child) in children(tree).iter().enumerate() {
        if let Some(next) = retain_leaves(child, keep) {
            kids.push(next);
            shares.push(size_at(tree, i));
        }
    }
    match kids.len() {
        0 => None,
        1 => kids.pop(),
        _ => {
            let sizes = numbers(&normalize(&shares));
            Some(flatten(spread(tree, [("children", Value::Array(kids)), ("sizes", sizes)])))
        }
    }
}

pub fn find_leaf<'a>(tree: &'a Node, id: &str) -> Option<&'a Node> {
    if is_leaf(tree) {
        return has_id(tree, id).then_some(tree);
    }
    children(tree).iter().find_map(|c| find_leaf(c, id))
}

/// Every leaf, left to right, top to bottom.
pub fn all_leaves(tree: &Node) -> Vec<&Node> {
    if is_leaf(tree) {
        return vec![tree];
    }
    children(tree).iter().flat_map(all_leaves).collect()
}

pub fn all_leaf_ids(tree: &Node) -> Vec<&str> {
    all_leaves(tree).into_iter().map(id_of).collect()
}

/// Every node's id, each split before its children.
pub fn all_node_ids(tree: &Node) -> Vec<&str> {
    if is_leaf(tree) {
        return vec![id_of(tree)];
    }
    let mut ids = vec![id_of(tree)];
    ids.extend(children(tree).iter().flat_map(all_node_ids));
    ids
}

/// `tree` with every leaf's fields changed by `change`.
pub fn map_leaves(tree: &Node, change: &impl Fn(&mut Map<String, Value>)) -> Node {
    if is_leaf(tree) {
        let mut leaf = object(tree);
        change(&mut leaf);
        return Value::Object(leaf);
    }
    if !tree.get("children").is_some_and(Value::is_array) {
        return tree.clone();
    }
    let kids = children(tree).iter().map(|c| map_leaves(c, change)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// Drops every pane's own font size (global zoom).
pub fn clear_all_font_sizes(tree: &Node) -> Node {
    // JavaScript's `delete`: the keys after it move up, they do not swap.
    map_leaves(tree, &|leaf| {
        leaf.shift_remove("fontSize");
    })
}

/// Gives every leaf a fresh id from `next`, in leaf order (a saved workspace opened twice must
/// not share pane ids). Split ids stay.
pub fn remint_leaf_ids(tree: &Node, next: &mut impl FnMut() -> String) -> Node {
    if is_leaf(tree) {
        return spread(tree, [("id", Value::String(next()))]);
    }
    let kids = children(tree).iter().map(|c| remint_leaf_ids(c, next)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// Gives the leaves `next` hands a new id for (it gets each leaf's id, in leaf order) that id; the
/// others, and every split id, stay.
pub fn remint_leaf_ids_where(tree: &Node, next: &mut impl FnMut(&str) -> Option<String>) -> Node {
    if is_leaf(tree) {
        return match next(id_of(tree)) {
            Some(id) => spread(tree, [("id", Value::String(id))]),
            None => tree.clone(),
        };
    }
    let kids = children(tree).iter().map(|c| remint_leaf_ids_where(c, next)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// The leaf fields [`set_leaf_meta`] patches, in the order it applies them: a field the leaf did
/// not have yet is appended, so the order is part of the saved JSON. `id`, `type` and `cwd` are
/// not among them — a patch never renames a leaf, turns it into a split or moves its folder.
pub const LEAF_META_FIELDS: [&str; 13] = [
    "name",
    "fontSize",
    "accountId",
    "ssh",
    "sshSession",
    "sshFolder",
    "startCommand",
    "shell",
    "browser",
    "nameBy",
    "block",
    "number",
    "chat",
];

/// Patches leaf `leaf_id`: a key missing from `patch` stays as it is, `null` removes it, any
/// other value replaces it. Keys other than [`LEAF_META_FIELDS`] are ignored.
pub fn set_leaf_meta(tree: &Node, leaf_id: &str, patch: &Map<String, Value>) -> Node {
    if is_leaf(tree) {
        if !has_id(tree, leaf_id) {
            return tree.clone();
        }
        let mut leaf = object(tree);
        for key in LEAF_META_FIELDS {
            match patch.get(key) {
                None => {}
                Some(Value::Null) => {
                    leaf.shift_remove(key);
                }
                Some(value) => {
                    leaf.insert(key.into(), value.clone());
                }
            }
        }
        return Value::Object(leaf);
    }
    let kids = children(tree).iter().map(|c| set_leaf_meta(c, leaf_id, patch)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// A stored tree brought up to the current shape, as every tree is on its way in: each split gets
/// `sizes` (from a legacy binary `ratio`, else even), and nested splits of one direction flatten.
/// `None` for a tree that cannot be read: a node that is not an object, or a split without a
/// `children` array.
///
/// A leaf an earlier version saved for a kind of pane that is gone ([`is_gone`]) is dropped, its
/// siblings take its room; a tree of nothing else becomes one plain leaf.
pub fn normalize_tree(node: &Node) -> Option<Node> {
    let tree = normalize_node(node)?;
    let Some(first) = all_leaves(&tree).into_iter().find(|l| is_gone(l)) else { return Some(tree) };
    let plain = create_leaf(id_of(first), first.get("cwd").and_then(Value::as_str));
    Some(retain_leaves(&tree, &mut |leaf: &Node| !is_gone(leaf)).unwrap_or(plain))
}

/// Whether `leaf` is of a kind only earlier versions had: an agent without a terminal (`acp`), or
/// a `block` this version has no part for.
fn is_gone(leaf: &Node) -> bool {
    let block = leaf.get("block").and_then(Value::as_str).unwrap_or_default();
    leaf.get("acp").is_some_and(|v| !v.is_null())
        || matches!(block, "office" | "smoke" | "activity")
        || block.starts_with("mod:")
}

fn normalize_node(node: &Node) -> Option<Node> {
    let map = node.as_object()?;
    if is_leaf(node) {
        return Some(node.clone());
    }
    let kids: Vec<Node> =
        map.get("children")?.as_array()?.iter().map(normalize_node).collect::<Option<_>>()?;
    let stored = map.get("sizes").and_then(Value::as_array).filter(|s| s.len() == kids.len());
    let sizes = match (stored, map.get("ratio").and_then(Value::as_f64)) {
        (Some(_), _) => normalize(&self::sizes(node)),
        (None, Some(ratio)) if kids.len() == 2 => vec![ratio, 1.0 - ratio],
        _ => even(kids.len()),
    };
    // `{type: 'split', id: node.id, direction: node.direction, ...}`: a field that is not there
    // stays out (JSON.stringify drops `undefined`), and nothing else comes along.
    let mut split = Map::new();
    split.insert("type".into(), "split".into());
    for key in ["id", "direction"] {
        if let Some(value) = map.get(key) {
            split.insert(key.into(), value.clone());
        }
    }
    split.insert("children".into(), Value::Array(kids));
    split.insert("sizes".into(), numbers(&sizes));
    Some(flatten(Value::Object(split)))
}

/// Leaves `a` and `b` trade places, each with all its fields (they describe the session running
/// in the pane, not the slot). The same tree when either is missing or they are one.
pub fn swap_leaves(tree: &Node, a: &str, b: &str) -> Node {
    if a == b {
        return tree.clone();
    }
    let (Some(leaf_a), Some(leaf_b)) = (find_leaf(tree, a), find_leaf(tree, b)) else {
        return tree.clone();
    };
    fn replace(node: &Node, a: &str, b: &str, leaf_a: &Node, leaf_b: &Node) -> Node {
        if is_leaf(node) {
            return if has_id(node, a) {
                leaf_b.clone()
            } else if has_id(node, b) {
                leaf_a.clone()
            } else {
                node.clone()
            };
        }
        let kids = children(node).iter().map(|c| replace(c, a, b, leaf_a, leaf_b)).collect();
        spread(node, [("children", Value::Array(kids))])
    }
    replace(tree, a, b, leaf_a, leaf_b)
}

/// Moves leaf `source` to side `edge` of leaf `target`. Taken out as [`close_leaf`] does it,
/// then put in: as a flat sibling taking half of the target's share when the target's split
/// already runs that way, else by wrapping the target in a new 50/50 split `new_split_id`. The
/// same tree when either is missing or they are one.
pub fn move_leaf_to_edge(
    tree: &Node,
    source: &str,
    target: &str,
    edge: Edge,
    new_split_id: &str,
) -> Node {
    if source == target {
        return tree.clone();
    }
    let (Some(moved), Some(_)) = (find_leaf(tree, source), find_leaf(tree, target)) else {
        return tree.clone();
    };
    let Some(rest) = close_leaf(tree, source) else { return tree.clone() };
    let (direction, before) = edge.split();
    fn insert(
        node: &Node,
        moved: &Node,
        target: &str,
        direction: Direction,
        before: bool,
        new_split_id: &str,
    ) -> Node {
        if is_leaf(node) {
            if !has_id(node, target) {
                return node.clone();
            }
            let pair = if before { [moved, node] } else { [node, moved] };
            return json!({
                "type": "split",
                "id": new_split_id,
                "direction": direction.as_str(),
                "children": pair,
                "sizes": [0.5, 0.5],
            });
        }
        let at = children(node).iter().position(|c| is_leaf_with(c, target));
        let runs_that_way =
            node.get("direction").and_then(Value::as_str) == Some(direction.as_str());
        if let Some(at) = at.filter(|_| runs_that_way) {
            let mut kids = children(node).to_vec();
            let mut sizes =
                node.get("sizes").and_then(Value::as_array).cloned().unwrap_or_default();
            let half = Value::from(size_at(node, at) / 2.0);
            if sizes.len() <= at {
                sizes.resize(at + 1, Value::Null);
            }
            sizes[at] = half.clone();
            let place = if before { at } else { at + 1 };
            kids.insert(place, moved.clone());
            sizes.insert(place.min(sizes.len()), half);
            return spread(
                node,
                [("children", Value::Array(kids)), ("sizes", Value::Array(sizes))],
            );
        }
        let kids = children(node)
            .iter()
            .map(|c| insert(c, moved, target, direction, before, new_split_id))
            .collect();
        spread(node, [("children", Value::Array(kids))])
    }
    insert(&rest, moved, target, direction, before, new_split_id)
}

/// `joined`, a whole tree, put at side `edge` of leaf `target`, in the arrangement it has. Where a
/// split runs that way already its panes come in as flat siblings, and that row evens out as
/// [`split_leaf`] leaves it; else the target is wrapped in a new split `new_split_id`. The same tree
/// without that target.
pub fn join_at_edge(
    tree: &Node,
    joined: &Node,
    target: &str,
    edge: Edge,
    new_split_id: &str,
) -> Node {
    let (direction, before) = edge.split();
    let even_row = |split: Node| {
        let flat = flatten(split);
        let sizes = numbers(&even(children(&flat).len()));
        spread(&flat, [("sizes", sizes)])
    };
    if is_leaf(tree) {
        if !has_id(tree, target) {
            return tree.clone();
        }
        let pair = if before { [joined, tree] } else { [tree, joined] };
        return even_row(json!({
            "type": "split",
            "id": new_split_id,
            "direction": direction.as_str(),
            "children": pair,
            "sizes": [0.5, 0.5],
        }));
    }
    let mut kids = children(tree).to_vec();
    let at = kids.iter().position(|c| is_leaf_with(c, target));
    let runs_that_way = tree.get("direction").and_then(Value::as_str) == Some(direction.as_str());
    if let Some(at) = at.filter(|_| runs_that_way) {
        kids.insert(if before { at } else { at + 1 }, joined.clone());
        return even_row(spread(tree, [("children", Value::Array(kids))]));
    }
    let kids = kids.iter().map(|c| join_at_edge(c, joined, target, edge, new_split_id)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// `tree` with a fresh id from `next` for every split; the leaves stay as they are.
pub fn remint_split_ids(tree: &Node, next: &mut impl FnMut() -> String) -> Node {
    if !is_split(tree) {
        return tree.clone();
    }
    let id = Value::String(next());
    let kids = children(tree).iter().map(|c| remint_split_ids(c, next)).collect();
    spread(tree, [("id", id), ("children", Value::Array(kids))])
}

/// A `rows` x `cols` grid of new leaves, row by row: one flat split when either is 1, else a column
/// of rows, every divider even. `cells` carries the wizard's picks per cell (`cwd`, `name`,
/// `accountId`, `ssh`, `startCommand`, `shell`). `next_split_id` is asked once per row
/// split, then once for the column. `None` for a size that is not a grid, or a wrong number of
/// `leaf_ids`.
pub fn build_grid(
    rows: usize,
    cols: usize,
    leaf_ids: &[&str],
    next_split_id: &mut impl FnMut() -> String,
    cells: &[Option<Map<String, Value>>],
) -> Option<Node> {
    if rows < 1 || cols < 1 || rows.checked_mul(cols) != Some(leaf_ids.len()) {
        return None;
    }
    let leaf_at = |i: usize| -> Node {
        let cell = cells.get(i).and_then(Option::as_ref);
        let mut leaf = Map::new();
        leaf.insert("type".into(), "leaf".into());
        leaf.insert("id".into(), leaf_ids[i].into());
        let Some(cell) = cell else { return Value::Object(leaf) };
        if let Some(cwd) = cell.get("cwd") {
            leaf.insert("cwd".into(), cwd.clone());
        }
        if let Some(v) = cell.get("name").filter(|v| js_truthy(v)) {
            leaf.insert("name".into(), v.clone());
        }
        if let Some(v) = cell.get("accountId").filter(|v| v.is_string()) {
            leaf.insert("accountId".into(), v.clone());
        }
        // A cell seldom has an `sshSession` yet (it is added later), but a pane that has one must
        // not lose it here.
        for key in ["ssh", "sshSession", "sshFolder", "startCommand", "shell", "chat"] {
            if let Some(v) = cell.get(key).filter(|v| js_truthy(v)) {
                leaf.insert(key.into(), v.clone());
            }
        }
        // Who named the pane, when its user did not (#553). Last, so the other fields keep their
        // order.
        if let Some(v) = cell.get("nameBy").filter(|v| v.is_object()) {
            leaf.insert("nameBy".into(), v.clone());
        }
        Value::Object(leaf)
    };
    let split = |id: String, direction: Direction, kids: Vec<Node>, n: usize| {
        json!({"type": "split", "id": id, "direction": direction.as_str(), "children": kids,
            "sizes": numbers(&even(n))})
    };
    if rows == 1 && cols == 1 {
        return Some(leaf_at(0));
    }
    if rows == 1 {
        return Some(split(
            next_split_id(),
            Direction::Row,
            (0..cols).map(leaf_at).collect(),
            cols,
        ));
    }
    if cols == 1 {
        return Some(split(
            next_split_id(),
            Direction::Column,
            (0..rows).map(leaf_at).collect(),
            rows,
        ));
    }
    let row_splits: Vec<Node> = (0..rows)
        .map(|r| {
            let kids = (0..cols).map(|c| leaf_at(r * cols + c)).collect();
            split(next_split_id(), Direction::Row, kids, cols)
        })
        .collect();
    Some(split(next_split_id(), Direction::Column, row_splits, rows))
}

/// Every split even again (undoes divider drags).
pub fn even_out(tree: &Node) -> Node {
    if is_leaf(tree) {
        return tree.clone();
    }
    let kids: Vec<Node> = children(tree).iter().map(even_out).collect();
    let sizes = numbers(&even(kids.len()));
    spread(tree, [("children", Value::Array(kids)), ("sizes", sizes)])
}

/// Turns the split that directly holds `leaf_id` (row and column swap; children and sizes stay),
/// then normalizes, as the next start would. The same tree for a leaf in no split.
pub fn flip_split_at(tree: &Node, leaf_id: &str) -> Node {
    fn walk(node: &Node, leaf_id: &str, flipped: &mut bool) -> Node {
        if is_leaf(node) {
            return node.clone();
        }
        if children(node).iter().any(|c| is_leaf_with(c, leaf_id)) {
            *flipped = true;
            let turned = if node.get("direction").and_then(Value::as_str) == Some("row") {
                "column"
            } else {
                "row"
            };
            return spread(node, [("direction", turned.into())]);
        }
        let kids = children(node).iter().map(|c| walk(c, leaf_id, flipped)).collect();
        spread(node, [("children", Value::Array(kids))])
    }
    let mut flipped = false;
    let next = walk(tree, leaf_id, &mut flipped);
    if flipped { normalize_tree(&next).unwrap_or(next) } else { tree.clone() }
}

/// Whether [`flip_split_at`] would change anything: the leaf is there, inside a split.
pub fn can_flip_split(tree: &Node, leaf_id: &str) -> bool {
    is_split(tree) && find_leaf(tree, leaf_id).is_some()
}

/// Sets sizes `index` and `index + 1` of split `split_id` (a divider drag; the caller keeps
/// their sum, so the other children stay put).
pub fn set_split_size_pair(tree: &Node, split_id: &str, index: usize, a: f64, b: f64) -> Node {
    if is_leaf(tree) {
        return tree.clone();
    }
    if has_id(tree, split_id) {
        let mut sizes = tree.get("sizes").and_then(Value::as_array).cloned().unwrap_or_default();
        // Past the end, JavaScript leaves holes, which JSON.stringify writes as `null`.
        if sizes.len() < index + 2 {
            sizes.resize(index + 2, Value::Null);
        }
        sizes[index] = Value::from(a);
        sizes[index + 1] = Value::from(b);
        return spread(tree, [("sizes", Value::Array(sizes))]);
    }
    let kids =
        children(tree).iter().map(|c| set_split_size_pair(c, split_id, index, a, b)).collect();
    spread(tree, [("children", Value::Array(kids))])
}

/// The node ids: `<prefix>-<n>` from one counter for every prefix.
#[derive(Clone, Debug, Default)]
pub struct Ids {
    n: u64,
}

impl Ids {
    pub fn next(&mut self, prefix: &str) -> String {
        self.n = self.n.saturating_add(1);
        format!("{prefix}-{}", self.n)
    }

    /// Moves the counter past every number an id ends in (`pane-12`), so ids made after a
    /// restore never meet the restored ones.
    /// A number past JavaScript's safe integers (a hand-edited id) is passed over: counting on
    /// from there would leave no room, and an id that big never meets one this counter makes.
    pub fn seed<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        const MAX_SAFE: u64 = (1 << 53) - 1;
        for id in ids {
            let Some((_, digits)) = id.rsplit_once('-') else { continue };
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                let n = digits.parse::<u64>().ok().filter(|n| *n <= MAX_SAFE);
                self.n = self.n.max(n.unwrap_or(0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(id: &str) -> Node {
        create_leaf(id, None)
    }

    #[test]
    fn a_split_wraps_a_lone_leaf_and_joins_a_row_flat() {
        let one = split_leaf(
            &leaf("pane-1"),
            "pane-1",
            Direction::Row,
            "split-2",
            "pane-3",
            Some("C:\\x"),
        );
        assert_eq!(
            one,
            json!({"type": "split", "id": "split-2", "direction": "row", "children": [
                {"type": "leaf", "id": "pane-1"}, {"type": "leaf", "id": "pane-3", "cwd": "C:\\x"}],
                "sizes": [0.5, 0.5]})
        );
        let two = split_leaf(&one, "pane-1", Direction::Row, "split-4", "pane-5", None);
        assert_eq!(all_leaf_ids(&two), ["pane-1", "pane-5", "pane-3"]);
        assert_eq!(sizes(&two), [1.0 / 3.0; 3]);
        // Across: wrapped in a column, the row keeps its sizes.
        let three = split_leaf(&two, "pane-5", Direction::Column, "split-6", "pane-7", None);
        assert_eq!(sizes(&three), [1.0 / 3.0; 3]);
        assert_eq!(id_of(&children(&three)[1]), "split-6");
        assert_eq!(
            all_node_ids(&three),
            ["split-2", "pane-1", "split-6", "pane-5", "pane-7", "pane-3"]
        );
    }

    #[test]
    fn closing_collapses_and_flattens() {
        let tree = json!({"type": "split", "id": "s1", "direction": "row", "children": [
            {"type": "leaf", "id": "a"},
            {"type": "split", "id": "s2", "direction": "column", "children": [
                {"type": "leaf", "id": "b"},
                {"type": "split", "id": "s3", "direction": "row", "children": [
                    {"type": "leaf", "id": "c"}, {"type": "leaf", "id": "d"}], "sizes": [0.5, 0.5]}],
                "sizes": [0.5, 0.5]}],
            "sizes": [0.5, 0.5]});
        // b goes: s2 is left with s3 alone, s3 takes its place and flattens into s1's row.
        let closed = close_leaf(&tree, "b").unwrap();
        assert_eq!(all_leaf_ids(&closed), ["a", "c", "d"]);
        assert_eq!(sizes(&closed), [0.5, 0.25, 0.25]);
        assert_eq!(close_leaf(&leaf("a"), "a"), None);
        assert_eq!(close_leaf(&leaf("a"), "x"), Some(leaf("a")));
        // #500: the first leaves only, as closing the rest would leave them.
        assert_eq!(first_leaves(&tree, 2), close_leaf(&close_leaf(&tree, "d").unwrap(), "c"));
        assert_eq!(all_leaf_ids(&first_leaves(&tree, 3).unwrap()), ["a", "b", "c"]);
        assert_eq!(first_leaves(&tree, 4), Some(tree.clone()));
        assert_eq!(first_leaves(&tree, 0), None);
    }

    #[test]
    fn delete_keeps_the_order_of_the_other_keys() {
        let tree =
            json!({"type": "leaf", "id": "a", "fontSize": 14, "name": "Anna", "accountId": "x"});
        let cleared = clear_all_font_sizes(&tree);
        let keys: Vec<&String> = cleared.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "name", "accountId"]);
        let patch = json!({"name": null, "shell": "cmd", "id": "x", "cwd": "y"});
        let patched = set_leaf_meta(&tree, "a", patch.as_object().unwrap());
        let keys: Vec<&String> = patched.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["type", "id", "fontSize", "accountId", "shell"]);
        assert_eq!(patched["id"], "a");
    }

    #[test]
    fn normalize_brings_old_trees_up_and_refuses_what_is_no_tree() {
        let legacy = json!({"type": "split", "id": "s", "direction": "row", "ratio": 0.25, "extra": 1,
            "children": [{"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]});
        assert_eq!(
            normalize_tree(&legacy).unwrap(),
            json!({"type": "split", "id": "s", "direction": "row", "children": [
                {"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}], "sizes": [0.25, 0.75]})
        );
        let bad_sizes = json!({"type": "split", "id": "s", "direction": "row", "sizes": [2, -1],
            "children": [{"type": "leaf", "id": "a"}, {"type": "leaf", "id": "b"}]});
        assert_eq!(sizes(&normalize_tree(&bad_sizes).unwrap()), [0.5, 0.5]);
        for bad in [
            json!(null),
            json!(3),
            json!("leaf"),
            json!({"type": "split"}),
            json!({"type": "split", "children": [null]}),
            json!({"type": "split", "children": {}}),
        ] {
            assert_eq!(normalize_tree(&bad), None, "{bad}");
        }
        // A leaf is taken as it is, whatever else it carries.
        let odd = json!({"type": "leaf", "browser": {"url": "x"}});
        assert_eq!(normalize_tree(&odd), Some(odd));
    }

    /// A pane an earlier version saved for a part that is gone goes: its sibling takes the room, and
    /// a tree of nothing else is one plain terminal pane.
    #[test]
    fn normalize_drops_the_leaves_of_a_kind_that_is_gone() {
        let acp = |id: &str| {
            json!({"type": "leaf", "id": id, "cwd": "/w", "name": "Agent",
            "startCommand": "x", "acp": {"agent": "claude"}})
        };
        let split = |kids: Vec<Node>| {
            json!({"type": "split", "id": "s", "direction": "row",
            "sizes": even(kids.len()), "children": kids})
        };
        let one = normalize_tree(&split(vec![acp("pane-1"), leaf("pane-2")])).unwrap();
        assert_eq!(one, leaf("pane-2"));
        let nested = split(vec![leaf("pane-1"), split(vec![acp("pane-2"), acp("pane-3")])]);
        assert_eq!(normalize_tree(&nested).unwrap(), leaf("pane-1"));
        let three = split(vec![leaf("pane-1"), acp("pane-2"), leaf("pane-3")]);
        let left = normalize_tree(&three).unwrap();
        assert_eq!(all_leaf_ids(&left), ["pane-1", "pane-3"]);
        assert_eq!(sizes(&left), [0.5, 0.5]);
        let plain = json!({"type": "leaf", "id": "pane-1", "cwd": "/w"});
        assert_eq!(normalize_tree(&acp("pane-1")).unwrap(), plain);
        assert_eq!(normalize_tree(&split(vec![acp("pane-1"), acp("pane-2")])).unwrap(), plain);
        let empty = json!({"type": "leaf", "id": "pane-1", "acp": {}});
        assert_eq!(normalize_tree(&empty).unwrap(), leaf("pane-1"));
        for block in ["office", "smoke", "activity", "mod:clock"] {
            let gone = json!({"type": "leaf", "id": "pane-1", "block": block});
            assert_eq!(normalize_tree(&gone).unwrap(), leaf("pane-1"), "{block}");
        }
        let kept = json!({"type": "leaf", "id": "pane-1", "block": "files"});
        assert_eq!(normalize_tree(&kept), Some(kept));
    }

    #[test]
    fn ids_count_on_from_the_highest_seen() {
        let mut ids = Ids::default();
        assert_eq!(ids.next("pane"), "pane-1");
        ids.seed(["pane-7", "split-12x", "a-b-3", "pane-", "x"]);
        assert_eq!(ids.next("split"), "split-8");
        ids.seed(["pane-2"]);
        assert_eq!(ids.next("pane"), "pane-9");
        // Too big to count on from: passed over, the next ids stay distinct.
        ids.seed(["split-99999999999999999999", "pane-9007199254740992"]);
        assert_eq!(ids.next("pane"), "pane-10");
        assert_eq!(ids.next("pane"), "pane-11");
        ids.seed(["pane-9007199254740991"]);
        assert_eq!(ids.next("pane"), "pane-9007199254740992");
    }
}
