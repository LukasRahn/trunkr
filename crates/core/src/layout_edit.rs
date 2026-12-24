//! Edits of a layout file's text (#940): what a divider's drag, a toggle's click and a drop in
//! Arrange write into the layout file in use. UI-free: the app reads the file's text as it is on
//! disk now, hands it here and writes what comes back.
//!
//! An edit changes the file's own JSON, so every key stays where it was and a key this version
//! does not know stays too; only the spacing is new (two spaces, a key per line). Nothing comes
//! back that [`parse`] would refuse: a text that no longer reads, a node that is gone or a result
//! the parser refuses is an `Err` with one short line, and the caller writes nothing.

use serde_json::{Map, Value, json};

use crate::floating::{Side, Third};
use crate::theme_file::Problem;
use crate::tree::Edge;
use crate::window_layout::{Block, DEFAULT_JSON, HeaderItem, Kind, Layout, SIDE_COLUMNS, parse};

/// What a divider's drag or a toggle's click changes of a node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// Its `size`, in whole pixels; `None` takes the key out, and the node grows.
    Size(Option<f32>),
    /// `"hidden": true`; `false` takes the key out.
    Hidden(bool),
    /// A float's `edge` and `align` (#1023): where a drag let it go.
    Float(Side, Third),
}

/// The text of the layout file `<id>.json` with `change` made to the node whose key is `key`
/// ([`crate::window_layout::Node::key`]). A block written as a plain text becomes an object only
/// when it gets a key to carry, and a change that changes nothing answers the text as it was.
pub fn change(id: &str, text: &str, key: &str, change: Change) -> Result<String, Problem> {
    let (layout, mut file) = read(id, text)?;
    let before = file.clone();
    let node = layout.nodes().into_iter().find(|node| node.key == key).ok_or_else(gone)?;
    let node = at_path(&mut file, &node.path).ok_or_else(gone)?;
    let keys = match change {
        Change::Size(size) => vec![("size", size.map(|size| Value::from(size.round() as i64)))],
        Change::Hidden(hidden) => vec![("hidden", hidden.then_some(Value::Bool(true)))],
        Change::Float(side, third) => {
            vec![("edge", Some(side.word().into())), ("align", Some(third.word().into()))]
        }
    };
    for (name, to) in keys {
        match (&mut *node, to) {
            (Value::Object(node), Some(to)) => {
                node.insert(name.to_owned(), to);
            }
            (Value::Object(node), None) => {
                node.shift_remove(name);
            }
            (node, Some(to)) => {
                let block = ("block".to_owned(), node.take());
                *node = Value::Object(Map::from_iter([block, (name.to_owned(), to)]));
            }
            (_, None) => {}
        }
    }
    if file == before {
        return Ok(text.to_owned());
    }
    write(id, &file)
}

fn gone() -> Problem {
    Problem("that block is no longer there".into())
}

fn refuse<T>(why: impl Into<String>) -> Result<T, Problem> {
    Err(Problem(why.into()))
}

/// What Arrange drags (#940).
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// The header's item at this place of [`Layout::header`].
    Header(usize),
    /// A block the body places.
    Body(Block),
}

/// Where Arrange drops a piece.
#[derive(Clone, Debug, PartialEq)]
pub enum Landing {
    /// On an edge of the body's node with this key: beside it, in a new row or column that
    /// takes the node's place, each of the two half of it.
    Beside(String, Edge),
    /// On the middle of the body's node with this key: the two share its place as tabs (the tab
    /// list, the workspaces and the account as a stack, which is how they draw).
    Onto(String),
    /// In the header, before the item at this place of [`Layout::header`]; its length: last.
    Header(usize),
    /// Out of the layout.
    Remove,
}

/// The keys that say how much room a node has in its line and when it shows.
const SLOT: [&str; 4] = ["id", "size", "hidden", "hideBelow"];

fn listed(block: &Block) -> bool {
    matches!(block, Block::Tabs | Block::Workspaces | Block::Account)
}

/// Whether Arrange can drop `piece` at `to`, as far as `layout` alone says: the preview shows
/// only what this takes, and [`arrange`] asks it first. The `Err` is one short line.
pub fn check(layout: &Layout, piece: &Piece, to: &Landing) -> Result<(), Problem> {
    let block = match piece {
        Piece::Header(i) => match layout.header.get(*i).ok_or_else(gone)? {
            HeaderItem::Block(place) => place.block.clone(),
            item => {
                return match to {
                    Landing::Header(_) => Ok(()),
                    // Arrange is in that menu.
                    Landing::Remove if *item == HeaderItem::Layouts => {
                        refuse("the Layouts menu stays in the header")
                    }
                    Landing::Remove => Ok(()),
                    _ => refuse(format!("{} stays in the header", item.name())),
                };
            }
        },
        Piece::Body(block) if layout.places(block) => block.clone(),
        Piece::Body(_) => return Err(gone()),
    };
    let (key, onto) = match to {
        Landing::Header(_) | Landing::Remove if block == Block::Panes => {
            return refuse("the panes stay in the body");
        }
        Landing::Header(_) if block == Block::Editor => {
            return refuse("the editor stays in the body");
        }
        Landing::Header(_) | Landing::Remove => return Ok(()),
        Landing::Beside(key, _) => (key, false),
        Landing::Onto(key) => (key, true),
    };
    let target = layout.nodes().into_iter().find(|node| node.key == *key).ok_or_else(gone)?;
    let name = block.name();
    // Beside the node it is the only one of: it would move nowhere.
    if let Kind::Tabs(places) | Kind::Stack(places) = &target.kind
        && !onto
        && places.len() == 1
        && places[0].block == block
    {
        return refuse(format!("{name} is there already"));
    }
    let fits = match &target.kind {
        Kind::Row(_) | Kind::Column(_) => return Err(gone()),
        Kind::Block(place) if place.block == block => {
            return refuse(format!("{name} is there already"));
        }
        _ if !onto => true,
        // The panes and the editor are never a tab, and a stack draws only its own three.
        Kind::Block(place) => {
            let alone = |b: &Block| matches!(b, Block::Panes | Block::Editor);
            !alone(&place.block) && !alone(&block) && listed(&place.block) == listed(&block)
        }
        Kind::Tabs(_) => !matches!(block, Block::Panes | Block::Editor) && !listed(&block),
        Kind::Stack(_) => listed(&block),
    };
    if fits { Ok(()) } else { refuse(format!("{name} cannot share that place")) }
}

/// The text of the layout file `<id>.json` with `piece` dropped at `to` (#940, Arrange). The
/// piece moves: it leaves where it was, and where its block lands (the body, or the header) any
/// other place of that block goes, so the drop is the one the parser reads. What the move
/// empties goes with it, and a row or a column left with one child gives that child its place.
/// A drop that changes nothing answers the text as it was.
pub fn arrange(id: &str, text: &str, piece: &Piece, to: &Landing) -> Result<String, Problem> {
    let (layout, mut file) = read(id, text)?;
    check(&layout, piece, to)?;
    // An item dropped before or after itself stays, also past an item the parser left out.
    if let (Piece::Header(i), Landing::Header(at)) = (piece, to)
        && (*at == *i || *at == i + 1)
    {
        return Ok(text.to_owned());
    }
    // The block the piece is, if it is one.
    let block = match piece {
        Piece::Header(i) => match layout.header.get(*i) {
            Some(HeaderItem::Block(place)) => Some(&place.block),
            _ => None,
        },
        Piece::Body(block) => Some(block),
    };
    // A block that leaves the layout leaves its header too, also the header a file without one
    // shows.
    let is_item =
        |item: &HeaderItem| matches!(item, HeaderItem::Block(p) if Some(&p.block) == block);
    let leaves_header = matches!(to, Landing::Remove) && layout.header.iter().any(is_item);
    if matches!(piece, Piece::Header(_)) || matches!(to, Landing::Header(_)) || leaves_header {
        own_header(&layout, &mut file);
    }
    // With the header its own: a drop that changes nothing writes nothing, not that either.
    let before = file.clone();
    // The piece out of its place, where a null stays until the end: no path moves meanwhile.
    let moved = match piece {
        Piece::Header(i) => {
            let at = header_index(&layout, *i).ok_or_else(gone)?;
            header_list(&mut file)?.get_mut(at).ok_or_else(gone)?.take()
        }
        Piece::Body(block) => take_block(&layout, &mut file, block).ok_or_else(gone)?,
    };
    if moved.is_null() {
        return Err(gone());
    }
    let block = block.map(Block::id);
    // Where the block lands, it is placed once: there. Out of the layout, it is placed nowhere.
    if let Some(block) = &block {
        let areas: &[&str] = match to {
            Landing::Beside(..) | Landing::Onto(_) => &["body"],
            Landing::Header(_) => &["header"],
            Landing::Remove => &["body", "header"],
        };
        for area in areas {
            if let Some(area) = file.get_mut(*area) {
                drop_block(area, block);
            }
        }
    }
    match to {
        Landing::Beside(key, edge) => {
            let target = layout.nodes().into_iter().find(|node| node.key == *key);
            let path = target.ok_or_else(gone)?.path.clone();
            let at = at_path(&mut file, &path).ok_or_else(gone)?;
            let line = match edge {
                Edge::Left | Edge::Right => "row",
                Edge::Top | Edge::Bottom => "column",
            };
            let mut old = at.take();
            // The new line takes the node's place in its own line, with what says how much room
            // that has and when it shows; the two in it share it in halves. Not with the panes
            // in it: they grow and always show, so their line has no size and no toggle's id,
            // and the node keeps its own.
            let mut node = Map::from_iter([(line.to_owned(), Value::Null)]);
            let panes = block.as_deref() == Some("panes");
            if let Some(old) = old.as_object_mut() {
                if !panes {
                    for key in SLOT {
                        if let Some(v) = old.shift_remove(key) {
                            node.insert(key.to_owned(), v);
                        }
                    }
                } else if path.rsplit_once('.').is_some_and(|(_, at)| !at.starts_with(line)) {
                    // Its size ran along its line; in the new one, the other way, it is none.
                    old.shift_remove("size");
                }
            }
            let (old, new) = (entry(old, &[]), entry(moved, &["size"]));
            let first = matches!(edge, Edge::Left | Edge::Top);
            let pair = if first { vec![new, old] } else { vec![old, new] };
            node.insert(line.to_owned(), Value::Array(pair));
            *at = Value::Object(node);
            if panes {
                panes_grow(&layout, &mut file, &path);
            }
        }
        Landing::Onto(key) => {
            let target = layout.nodes().into_iter().find(|node| node.key == *key);
            let target = target.ok_or_else(gone)?;
            let at = at_path(&mut file, &target.path).ok_or_else(gone)?;
            let new = entry(moved, &SLOT);
            match &target.kind {
                Kind::Tabs(_) | Kind::Stack(_) => {
                    let list = if matches!(target.kind, Kind::Tabs(_)) { "tabs" } else { "stack" };
                    let list = at.get_mut(list).and_then(Value::as_array_mut);
                    list.ok_or_else(gone)?.push(new);
                }
                Kind::Block(place) => {
                    let list = if listed(&place.block) { "stack" } else { "tabs" };
                    *at = shared(at.take(), new, list);
                }
                Kind::Row(_) | Kind::Column(_) => return Err(gone()),
            }
        }
        Landing::Header(to) => {
            let new = if block.is_some() { entry(moved, &SLOT) } else { moved };
            let at = header_index(&layout, *to);
            let list = header_list(&mut file)?;
            let at = at.unwrap_or(list.len()).min(list.len());
            list.insert(at, new);
        }
        Landing::Remove => {}
    }
    if let Some(list) = file.get_mut("header").and_then(Value::as_array_mut) {
        list.retain(|item| !item.is_null());
    }
    if let Some(body) = file.get_mut("body") {
        sweep(body);
    }
    drop_lost_toggles(id, &layout, &mut file);
    if file == before {
        return Ok(text.to_owned());
    }
    write(id, &file)
}

/// The lines above the body's node at `path`, which now hold the panes, without what would
/// keep the panes from growing or showing: their `size`, `hidden` and `hideBelow`, and the id of
/// a side column ([`SIDE_COLUMNS`], which hides and takes a stored width). Only the lines the
/// panes come into.
fn panes_grow(layout: &Layout, file: &mut Value, path: &str) {
    // A line that held the panes already keeps what the user gave it.
    let held: Vec<&str> = layout.way_to(&Block::Panes).iter().map(|n| n.path.as_str()).collect();
    let ends = path.match_indices(']').map(|(at, _)| at + 1);
    for end in std::iter::once("body".len()).chain(ends).filter(|&end| end < path.len()) {
        if held.contains(&&path[..end]) {
            continue;
        }
        if let Some(line) = at_path(file, &path[..end]).and_then(Value::as_object_mut) {
            for key in ["size", "hidden", "hideBelow"] {
                line.shift_remove(key);
            }
            if line.get("id").and_then(Value::as_str).is_some_and(|id| SIDE_COLUMNS.contains(&id)) {
                line.shift_remove("id");
            }
        }
    }
}

/// The header's toggles that read before the drop and do not now (their node went, or holds the
/// panes) out of the file's header: the parser would warn on every look, and Arrange shows no
/// head to take them out by. A file without a header keeps the one it shows.
fn drop_lost_toggles(id: &str, layout: &Layout, file: &mut Value) {
    let Ok(text) = serde_json::to_string(file) else { return };
    let Ok(now) = parse(id, &text).layout else { return };
    let lost: Vec<&str> = layout
        .header
        .iter()
        .filter_map(|item| match item {
            HeaderItem::Toggle(toggle) if !now.header.contains(item) => Some(toggle.as_str()),
            _ => None,
        })
        .collect();
    if let Some(list) = file.get_mut("header").and_then(Value::as_array_mut) {
        list.retain(|item| {
            let toggle = item.get("toggle").and_then(Value::as_str);
            !toggle.is_some_and(|toggle| lost.contains(&toggle))
        });
    }
}

/// The default layout as a file of the user's own, named `name` (#940): Arrange works on this
/// copy, so the default itself never changes. `left` and `right` are the sidebar and the panel
/// as this device has them (how wide, whether it shows), which the default keeps in `ui` and a
/// layout file in itself: the copy draws as the default did.
pub fn default_copy(name: &str, left: (f32, bool), right: (f32, bool)) -> String {
    let mut file: Value = serde_json::from_str(DEFAULT_JSON).expect("the default layout reads");
    file["name"] = name.into();
    let mut text = serde_json::to_string_pretty(&file).expect("JSON writes");
    text.push('\n');
    for (key, (width, shown)) in [("#left", left), ("#right", right)] {
        for to in [Change::Size(Some(width)), Change::Hidden(!shown)] {
            text = change("my-layout", &text, key, to).expect("the default has both sides");
        }
    }
    text
}

/// The file's `header` as a list of its own: a file without one gets the header the layout
/// reads for it, so an item can move in it.
fn own_header(layout: &Layout, file: &mut Value) {
    let Some(top) = file.as_object_mut() else { return };
    if top.contains_key("header") {
        return;
    }
    let items = layout.header.iter().map(|item| match item {
        HeaderItem::Toggle(id) => json!({ "toggle": id }),
        item => Value::from(item.id()),
    });
    top.insert("header".to_owned(), Value::Array(items.collect()));
}

fn header_list(file: &mut Value) -> Result<&mut Vec<Value>, Problem> {
    file.get_mut("header").and_then(Value::as_array_mut).ok_or_else(gone)
}

/// Where the file's `header` has the item at `at` of the layout's; `None` past its last.
fn header_index(layout: &Layout, at: usize) -> Option<usize> {
    if at >= layout.header.len() {
        return None;
    }
    // A header [`own_header`] wrote has every item where the layout has it.
    Some(layout.header_at.get(at).copied().unwrap_or(at))
}

/// The place of `block` in the body, taken out of the file: a null stays where it was.
fn take_block(layout: &Layout, file: &mut Value, block: &Block) -> Option<Value> {
    let way = layout.way_to(block);
    let node = way.last()?;
    let at = at_path(file, &node.path)?;
    let list = match &node.kind {
        Kind::Tabs(_) => at.get_mut("tabs")?,
        Kind::Stack(_) => at.get_mut("stack")?,
        _ => return Some(at.take()),
    };
    let id = block.id();
    list.as_array_mut()?.iter_mut().find(|item| names(item, &id)).map(Value::take)
}

/// Whether `v` places the block `id`: its id as a text, or an object with it as `block`.
fn names(v: &Value, id: &str) -> bool {
    v.as_str().or_else(|| v.get("block")?.as_str()) == Some(id)
}

/// Every place of the block `id` in `v` (the body, or the header's list) made a null.
fn drop_block(v: &mut Value, id: &str) {
    if names(v, id) {
        *v = Value::Null;
        return;
    }
    match v {
        Value::Array(list) => list.iter_mut().for_each(|item| drop_block(item, id)),
        // A block's (or a toggle's) own keys are not lines, whatever they are called (`block`
        // first, as the parser reads a node).
        Value::Object(node) if node.contains_key("block") || node.contains_key("toggle") => {}
        Value::Object(node) => {
            for (key, list) in node.iter_mut() {
                if matches!(key.as_str(), "row" | "column" | "tabs" | "stack") {
                    drop_block(list, id);
                }
            }
        }
        _ => {}
    }
}

/// A block without the keys `without`, and as a plain text when only its id is left.
fn entry(mut v: Value, without: &[&str]) -> Value {
    if let Some(node) = v.as_object_mut() {
        for key in without {
            node.shift_remove(*key);
        }
        if node.len() == 1
            && let Some(block) = node.get("block").filter(|block| block.is_string())
        {
            return block.clone();
        }
    }
    v
}

/// The block node `old` as a `tabs` or `stack` node (`list`) of its block and `new`: the list
/// where `block` was, the block's own `form` and `open` with it in there, every other key as
/// it was.
fn shared(old: Value, new: Value, list: &str) -> Value {
    let mut node = Map::new();
    let mut first = Map::new();
    match old {
        Value::Object(old) => {
            for (key, v) in old {
                match key.as_str() {
                    "block" => {
                        node.insert(list.to_owned(), Value::Null);
                        first.insert(key, v);
                    }
                    "form" | "open" => {
                        first.insert(key, v);
                    }
                    _ => {
                        node.insert(key, v);
                    }
                }
            }
        }
        block => {
            first.insert("block".to_owned(), block);
        }
    }
    let first = entry(Value::Object(first), &[]);
    node.insert(list.to_owned(), Value::Array(vec![first, new]));
    Value::Object(node)
}

/// The nulls a move left taken out of the body's node `v`, and what that emptied with them: a
/// node left without a block or a child goes, and a row or a column left with one child gives
/// that child its place ([`alone`]). A node the move took nothing from stays as it is.
fn sweep(v: &mut Value) {
    let left = {
        let Some(node) = v.as_object_mut() else { return };
        // `block` first, as the parser reads a node.
        if node.contains_key("block") {
            return;
        }
        let kinds = ["row", "column", "tabs", "stack"];
        let Some(kind) = kinds.into_iter().find(|kind| node.contains_key(*kind)) else { return };
        let Some(list) = node.get_mut(kind).and_then(Value::as_array_mut) else { return };
        let line = matches!(kind, "row" | "column");
        if line {
            list.iter_mut().for_each(sweep);
        }
        let before = list.len();
        list.retain(|item| !item.is_null());
        // Only what the move emptied: a list it took nothing from stays as the file has it.
        if list.len() == before {
            return;
        }
        match list.len() {
            0 => Value::Null,
            1 if line => {
                let mut child = list.remove(0);
                // Its keys would be written over the child's own: then the line of one stays,
                // which the parser reads as well. The child's size was along it: it fills it now.
                let clash = child.as_object().is_some_and(|own| {
                    own.keys().any(|key| key != "size" && key != kind && node.contains_key(key))
                });
                if clash {
                    if let Some(own) = child.as_object_mut() {
                        own.shift_remove("size");
                    }
                    let child = entry(child, &[]);
                    node.insert(kind.to_owned(), Value::Array(vec![child]));
                    return;
                }
                alone(child, std::mem::take(node), kind)
            }
            _ => return,
        }
    };
    *v = left;
}

/// The one child left of the row or column `line`, in that one's place: the line's own keys go
/// to it. Its `size` was along the line that is gone, so only the line's holds.
fn alone(child: Value, mut line: Map<String, Value>, kind: &str) -> Value {
    line.shift_remove(kind);
    let mut node = match child {
        Value::Object(node) => node,
        block => Map::from_iter([("block".to_owned(), block)]),
    };
    node.shift_remove("size");
    for (key, v) in line {
        node.insert(key, v);
    }
    entry(Value::Object(node), &[])
}

/// The file's text as a layout and as its own JSON; an `Err` when it does not read.
fn read(id: &str, text: &str) -> Result<(Layout, Value), Problem> {
    let layout = parse(id, text).layout?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let file = serde_json::from_str(text).map_err(|e| Problem(format!("not JSON: {e}")))?;
    Ok((layout, file))
}

/// `file` as a layout file's text, if the parser takes it.
fn write(id: &str, file: &Value) -> Result<String, Problem> {
    let mut text = serde_json::to_string_pretty(file).map_err(|e| Problem(e.to_string()))?;
    text.push('\n');
    parse(id, &text).layout?;
    Ok(text)
}

/// The value at `path` in a layout file (`body.row[2].column[0]`, also `body.tabs[1]`).
fn at_path<'a>(file: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut rest = path.strip_prefix("body")?;
    let mut at = file.get_mut("body")?;
    while !rest.is_empty() {
        let (kind, tail) = rest.strip_prefix('.')?.split_once('[')?;
        let (index, tail) = tail.split_once(']')?;
        at = at.get_mut(kind)?.get_mut(index.parse::<usize>().ok()?)?;
        rest = tail;
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window_layout::{Node, Place};

    /// #1023: WHEN the user drags a floating block and lets go THEN it is there after a
    /// restart: the file keeps its new edge and third.
    #[test]
    fn a_dropped_float_keeps_its_edge_and_third_in_the_file() {
        let text = r#"{"body": {"row": ["panes"], "float": ["mod:clock",
            {"block": "files", "id": "notes", "edge": "top", "peek": 6}]}}"#;
        let moved = change("x", text, "body.float[0]", Change::Float(Side::Left, Third::Center));
        let moved = moved.unwrap();
        let layout = parse("x", &moved).layout.unwrap();
        let float = &layout.body.floats[0];
        assert_eq!((float.side, float.third), (Side::Left, Third::Center));
        assert_eq!(float.place().block, Block::Mod("clock".into()));
        // By its id, and its other keys stay.
        let moved = change("x", &moved, "#notes", Change::Float(Side::Bottom, Third::Start));
        let layout = parse("x", &moved.unwrap()).layout.unwrap();
        let float = &layout.body.floats[1];
        assert_eq!((float.side, float.third, float.peek), (Side::Bottom, Third::Start, Some(6.0)));
    }

    /// A layout with a key the app does not know at every level, and its keys out of the usual
    /// order.
    const FILE: &str = r#"{"glow": 1, "name": "Focus",
        "body": {"gap": 4, "row": [
            {"size": 240, "note": "mine", "id": "side", "stack": ["tabs"]},
            "panes",
            "files",
            {"tabs": ["memory", "activity"], "hidden": false}
        ]}}"#;

    fn nodes(text: &str) -> Vec<Node> {
        let layout = parse("focus", text).layout.unwrap();
        match layout.body.kind {
            Kind::Row(children) => children,
            other => panic!("not a row: {other:?}"),
        }
    }

    fn keys(value: &Value) -> Vec<&str> {
        value.as_object().unwrap().keys().map(String::as_str).collect()
    }

    fn json(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_size_is_set_in_place_and_every_other_key_stays() {
        let out = change("focus", FILE, "#side", Change::Size(Some(311.6))).unwrap();
        assert_eq!(nodes(&out)[0].size, Some(312.0), "whole pixels");
        let file = json(&out);
        assert_eq!(keys(&file), ["glow", "name", "body"]);
        assert_eq!(keys(&file["body"]), ["gap", "row"]);
        let side = &file["body"]["row"][0];
        assert_eq!(keys(side), ["size", "note", "id", "stack"]);
        assert_eq!(side["note"], "mine");
        // Everything but the size is as it was.
        let mut before = json(FILE);
        before["body"]["row"][0]["size"] = 312.into();
        assert_eq!(file, before);
    }

    #[test]
    fn a_new_key_goes_after_the_nodes_own() {
        let out = change("focus", FILE, "#side", Change::Hidden(true)).unwrap();
        assert!(nodes(&out)[0].hidden);
        let side = &json(&out)["body"]["row"][0];
        assert_eq!(keys(side), ["size", "note", "id", "stack", "hidden"]);
    }

    #[test]
    fn a_plain_block_becomes_an_object_only_to_carry_a_key() {
        let key = "body.row[2]";
        // Nothing to take out: it stays a text, and the file as it was written.
        for nothing in [Change::Size(None), Change::Hidden(false)] {
            assert_eq!(change("focus", FILE, key, nothing).unwrap(), FILE);
        }
        assert_eq!(change("focus", FILE, "#side", Change::Size(Some(240.0))).unwrap(), FILE);
        let out = change("focus", FILE, key, Change::Size(Some(280.0))).unwrap();
        assert_eq!(json(&out)["body"]["row"][2], json(r#"{"block": "files", "size": 280}"#));
        assert_eq!(nodes(&out)[2].size, Some(280.0));
        let out = change("focus", &out, key, Change::Hidden(true)).unwrap();
        let files = &json(&out)["body"]["row"][2];
        assert_eq!(*files, json(r#"{"block": "files", "size": 280, "hidden": true}"#));
    }

    #[test]
    fn a_key_is_taken_out_again() {
        let out = change("focus", FILE, "#side", Change::Size(None)).unwrap();
        assert_eq!(keys(&json(&out)["body"]["row"][0]), ["note", "id", "stack"]);
        assert_eq!(nodes(&out)[0].size, None);
        // `"hidden": false` goes as `"hidden": true` does: shown is the key left out.
        let key = "body.row[3]";
        let hidden = change("focus", FILE, key, Change::Hidden(true)).unwrap();
        assert_eq!(keys(&json(&hidden)["body"]["row"][3]), ["tabs", "hidden"]);
        assert!(nodes(&hidden)[3].hidden);
        let shown = change("focus", &hidden, key, Change::Hidden(false)).unwrap();
        assert_eq!(keys(&json(&shown)["body"]["row"][3]), ["tabs"]);
    }

    #[test]
    fn the_text_comes_back_with_two_spaces() {
        let text = r#"{"body":{"row":["panes",{"block":"files"}]}}"#;
        let out = change("x", text, "body.row[1]", Change::Size(Some(300.0))).unwrap();
        let want = "{\n  \"body\": {\n    \"row\": [\n      \"panes\",\n      {\n        \
            \"block\": \"files\",\n        \"size\": 300\n      }\n    ]\n  }\n}\n";
        assert_eq!(out, want);
    }

    /// The first of two nodes with one id has it, as the parser reads them.
    #[test]
    fn an_id_used_twice_names_the_node_the_parser_gave_it() {
        let text = r#"{"body":{"row":["panes",{"id":"a","block":"files"},
            {"id":"a","block":"memory"}]}}"#;
        let out = change("x", text, "#a", Change::Size(Some(300.0))).unwrap();
        let row = &json(&out)["body"]["row"];
        assert_eq!(row[1]["size"], 300);
        assert!(row[2].get("size").is_none());
        // The second is found where the file has it.
        let out = change("x", text, "body.row[2]", Change::Size(Some(320.0))).unwrap();
        assert_eq!(json(&out)["body"]["row"][2]["size"], 320);
    }

    #[test]
    fn a_text_that_no_longer_reads_or_a_node_that_is_gone_changes_nothing() {
        let size = Change::Size(Some(300.0));
        let broken = change("focus", "{", "#side", size).unwrap_err();
        assert!(broken.0.starts_with("not JSON at line 1"), "{broken}");
        let refused = change("focus", r#"{"body":"files"}"#, "body", size).unwrap_err();
        assert_eq!(refused.0, "body: no \"panes\" in the body");
        for key in ["#nope", "body.row[9]", "body.tabs[0]"] {
            assert_eq!(
                change("focus", FILE, key, size).unwrap_err().0,
                "that block is no longer there",
                "{key}"
            );
        }
    }

    /// What the parser would refuse is not written: here a file just under the size cap, which
    /// its new spacing takes over it.
    #[test]
    fn a_result_the_parser_refuses_is_an_error() {
        let long = "x".repeat(crate::window_layout::MAX_BYTES as usize - 80);
        let text = format!(r#"{{"body":{{"row":["panes","files"]}},"note":"{long}"}}"#);
        assert!(parse("x", &text).layout.is_ok(), "the file itself reads");
        let refused = change("x", &text, "body.row[1]", Change::Size(Some(300.0))).unwrap_err();
        assert_eq!(refused.0, "larger than 256 KB");
    }

    /// The panes, Files and Memory as tabs with a toggle, and Activity as a board.
    const NOTES: &str = r#"{"name": "Notes",
        "header": ["brand", "future", "space", {"toggle": "notes"}, "office", "layouts"],
        "body": {"row": [
            "panes",
            {"id": "notes", "tabs": ["files", "memory"], "size": 300, "mine": 1},
            {"block": "activity", "form": "board", "size": 260, "id": "act"}
        ]}}"#;

    fn dropped(text: &str, piece: Piece, to: Landing) -> Value {
        let out = arrange("notes", text, &piece, &to).unwrap();
        assert!(parse("notes", &out).layout.is_ok());
        json(&out)
    }

    fn body(block: &str) -> Piece {
        Piece::Body(Block::from_id(block).unwrap())
    }

    fn beside(key: &str, edge: Edge) -> Landing {
        Landing::Beside(key.to_owned(), edge)
    }

    fn onto(key: &str) -> Landing {
        Landing::Onto(key.to_owned())
    }

    /// #940: on an edge, the piece and the node share the node's place in a new row or column,
    /// which takes what says how much room that place has.
    #[test]
    fn a_drop_on_an_edge_puts_the_piece_beside_the_node() {
        let file = dropped(NOTES, body("activity"), beside("#notes", Edge::Bottom));
        let want = json(
            r#"["panes", {"column": [{"tabs": ["files", "memory"], "mine": 1},
                {"block": "activity", "form": "board", "id": "act"}],
                "id": "notes", "size": 300}]"#,
        );
        assert_eq!(file["body"]["row"], want);
        assert_eq!(keys(&file["body"]["row"][1]), ["column", "id", "size"]);
        assert_eq!(keys(&file), ["name", "header", "body"]);
        // Left and top: the piece first. A plain block stays a plain text.
        let file = dropped(NOTES, body("memory"), beside("body.row[0]", Edge::Left));
        let want = json(
            r#"[{"row": ["memory", "panes"]},
                {"id": "notes", "tabs": ["files"], "size": 300, "mine": 1},
                {"block": "activity", "form": "board", "size": 260, "id": "act"}]"#,
        );
        assert_eq!(file["body"]["row"], want);
        let file = dropped(NOTES, body("files"), beside("#act", Edge::Top));
        assert_eq!(
            file["body"]["row"][2],
            json(
                r#"{"column": ["files", {"block": "activity", "form": "board"}],
                    "size": 260, "id": "act"}"#
            )
        );
        // The panes move as any block does.
        let file = dropped(NOTES, body("panes"), beside("#act", Edge::Right));
        assert_eq!(file["body"]["row"][1]["row"][1], "panes");
        assert_eq!(file["body"]["row"].as_array().unwrap().len(), 2);
    }

    /// #940: the panes dropped on a node's edge leave the node its size and its toggle's id:
    /// the panes grow and always show, so their new line has neither.
    #[test]
    fn the_panes_on_an_edge_leave_the_node_its_keys() {
        let file = dropped(NOTES, body("panes"), beside("#act", Edge::Right));
        let want = json(
            r#"[{"id": "notes", "tabs": ["files", "memory"], "size": 300, "mine": 1},
                {"row": [{"block": "activity", "form": "board", "size": 260, "id": "act"},
                    "panes"]}]"#,
        );
        assert_eq!(file["body"]["row"], want);
    }

    /// #940: a drop sweeps only the lists it took from: a line of one the user wrote stays.
    #[test]
    fn a_drop_leaves_the_lines_it_did_not_touch() {
        let text = r#"{"body": {"row": ["panes", {"column": ["files"], "size": 240}, "memory",
            "activity"]}}"#;
        let file = dropped(text, body("activity"), onto("body.row[2]"));
        let want = json(
            r#"["panes", {"column": ["files"], "size": 240}, {"tabs": ["memory", "activity"]}]"#,
        );
        assert_eq!(file["body"]["row"], want);
    }

    /// #940: Remove takes the block out of every place it has, the header's too, also the
    /// header a file without one shows.
    #[test]
    fn remove_takes_every_place_of_the_block() {
        let text =
            r#"{"header": ["brand", "files", "layouts"], "body": {"row": ["panes", "files"]}}"#;
        let file = dropped(text, body("files"), Landing::Remove);
        assert_eq!(file["header"], json(r#"["brand", "layouts"]"#));
        assert_eq!(file["body"], json(r#""panes""#));
        let shown = crate::window_layout::default_layout().header;
        let in_header = |file: &Value, id: &str| {
            file["header"].as_array().unwrap().iter().any(|item| {
                item.as_str() == Some(id) || item.get("block").and_then(Value::as_str) == Some(id)
            })
        };
        let bare = r#"{"body": {"row": ["panes", "files", "office"]}}"#;
        let office = HeaderItem::Block(Place::of(Block::Office));
        assert!(shown.contains(&office), "the default header has no Office any more");
        let file = dropped(bare, body("office"), Landing::Remove);
        assert!(!in_header(&file, "office"), "still in the header: {}", file["header"]);
        assert_eq!(file["body"]["row"], json(r#"["panes", "files"]"#));
    }

    /// The warnings the parser has for `text`.
    fn warned(text: &str) -> Vec<String> {
        parse("notes", text).warnings.into_iter().map(|w| w.0).collect()
    }

    /// #940: a line left with one child whose keys it shares stays a line of one: the child's
    /// own id (and the header's toggle of it) is not written over.
    #[test]
    fn a_line_of_one_keeps_its_childs_keys() {
        let text = r#"{"header": ["brand", {"toggle": "side"}, {"toggle": "files"}, "space",
            "layouts"], "body": {"row": ["panes", {"id": "side", "column": [
            {"id": "files", "block": "files", "size": 260}, "memory"], "size": 300}]}}"#;
        let file = dropped(text, body("memory"), Landing::Remove);
        let want = r#"{"id": "side", "column": [{"id": "files", "block": "files"}], "size": 300}"#;
        assert_eq!(file["body"]["row"][1], json(want));
        assert_eq!(file["header"].as_array().unwrap().len(), 5, "a toggle went");
        assert_eq!(warned(&file.to_string()), Vec::<String>::new());
    }

    /// #940: the panes dropped into a line with a size (the default's right panel) leave every
    /// line above them growing and showing, and the toggle of one that holds them now goes.
    #[test]
    fn the_panes_leave_no_size_on_the_lines_above_them() {
        // The panel hidden: its line has `hidden` too.
        let copy = default_copy("Mine", (220.0, true), (300.0, false));
        let once = arrange("mine", &copy, &body("files"), &beside("#right", Edge::Bottom)).unwrap();
        let file = json(&once);
        assert_eq!(file["body"]["row"][2]["column"][1], "files", "{file}");
        let file = dropped(&once, body("panes"), beside("body.row[2].column[1]", Edge::Left));
        let right = &file["body"]["row"][1];
        assert_eq!(right["column"][1], json(r#"{"row": ["panes", "files"]}"#), "{file}");
        for key in ["size", "hidden", "hideBelow", "id"] {
            assert!(right.get(key).is_none(), "{key} on the line of the panes: {right}");
        }
        let header = file["header"].as_array().unwrap();
        let toggle = |id: &str| header.iter().any(|item| item.get("toggle") == Some(&json!(id)));
        assert!(toggle("left") && !toggle("right"), "{}", file["header"]);
        assert_eq!(warned(&file.to_string()), Vec::<String>::new());
    }

    /// #940: the panes on the top or bottom edge of a node in a row: the node's width is not
    /// its height in the new column.
    #[test]
    fn the_panes_across_a_line_take_the_nodes_size_out() {
        let copy = default_copy("Mine", (220.0, true), (300.0, false));
        let file = dropped(&copy, body("panes"), beside("#left", Edge::Top));
        let column = &file["body"]["row"][0]["column"];
        assert_eq!(column[0], "panes", "{file}");
        assert_eq!(column[1]["id"], "left");
        assert!(column[1].get("size").is_none(), "{}", column[1]);
        // Along the line, it keeps it.
        let file = dropped(&copy, body("panes"), beside("#left", Edge::Right));
        assert_eq!(file["body"]["row"][0]["row"][0]["size"], 220, "{file}");
    }

    /// #940: a toggle whose node a drop takes away goes with it.
    #[test]
    fn a_toggle_goes_with_its_node() {
        let text = r#"{"header": ["brand", {"toggle": "notes"}, "layouts"],
            "body": {"row": ["panes", {"id": "notes", "tabs": ["files"], "size": 300}]}}"#;
        let file = dropped(text, body("files"), Landing::Remove);
        assert_eq!(file["header"], json(r#"["brand", "layouts"]"#));
        assert_eq!(file["body"], json(r#""panes""#));
        let file = dropped(text, body("files"), Landing::Header(0));
        assert_eq!(file["header"], json(r#"["files", "brand", "layouts"]"#));
    }

    /// #940: a block's own keys are not lines, whatever they are called.
    #[test]
    fn a_drop_stays_out_of_a_blocks_own_keys() {
        let text =
            r#"{"body": {"row": ["panes", {"block": "files", "row": ["memory"]}, "memory"]}}"#;
        let file = dropped(text, body("memory"), Landing::Remove);
        let want = json(r#"["panes", {"block": "files", "row": ["memory"]}]"#);
        assert_eq!(file["body"]["row"], want);
        // Nor a toggle's.
        let text = r#"{"header": ["brand", {"toggle": "notes", "tabs": ["files"]}, "layouts"],
            "body": {"row": ["panes", {"id": "notes", "tabs": ["files", "memory"]}]}}"#;
        let file = dropped(text, body("files"), Landing::Remove);
        assert_eq!(file["header"][1], json(r#"{"toggle": "notes", "tabs": ["files"]}"#));
    }

    /// #940: the panes dropped within the line that holds them already leave its size as it was.
    #[test]
    fn the_panes_keep_the_size_of_the_line_they_were_in() {
        let text = r#"{"body": {"row": [{"column": ["panes", "files"], "size": 900, "note": "mine"},
            "memory"]}}"#;
        let same = arrange("x", text, &body("panes"), &beside("body.row[0].column[1]", Edge::Top));
        assert_eq!(same.unwrap(), text, "a drop that moves nothing wrote the file");
        let file = dropped(text, body("panes"), beside("body.row[0].column[1]", Edge::Bottom));
        assert_eq!(file["body"]["row"][0]["size"], 900, "{file}");
    }

    /// #940: on the middle, the two share the place: tabs, or a stack for the sidebar's lists.
    #[test]
    fn a_drop_on_the_middle_makes_the_two_share_the_place() {
        let file = dropped(NOTES, body("activity"), onto("#notes"));
        let want = json(
            r#"["panes", {"id": "notes", "tabs": ["files", "memory",
                {"block": "activity", "form": "board"}], "size": 300, "mine": 1}]"#,
        );
        assert_eq!(file["body"]["row"], want);
        // A block node becomes tabs where its `block` was; its form goes in with it.
        let file = dropped(NOTES, body("memory"), onto("#act"));
        let want = json(
            r#"{"tabs": [{"block": "activity", "form": "board"}, "memory"],
                "size": 260, "id": "act"}"#,
        );
        assert_eq!(file["body"]["row"][2], want);
        assert_eq!(keys(&file["body"]["row"][2]), ["tabs", "size", "id"]);
        assert_eq!(file["body"]["row"][1]["tabs"], json(r#"["files"]"#));
        // A plain text too, and the lists as a stack.
        let lists = r#"{"body": {"row": ["tabs", "workspaces", "panes", "files", "memory"]}}"#;
        let file = dropped(lists, body("workspaces"), onto("body.row[0]"));
        let want = json(r#"[{"stack": ["tabs", "workspaces"]}, "panes", "files", "memory"]"#);
        assert_eq!(file["body"]["row"], want);
        let file = dropped(lists, body("memory"), onto("body.row[3]"));
        let want = json(r#"["tabs", "workspaces", "panes", {"tabs": ["files", "memory"]}]"#);
        assert_eq!(file["body"]["row"], want);
    }

    /// #940: on the header, the piece becomes an item where it was dropped; an item moves in
    /// the header by the same drop, past what the parser left out.
    #[test]
    fn a_drop_on_the_header_makes_the_piece_an_item_there() {
        // The layout's header: brand, space, the toggle, office, layouts.
        let file = dropped(NOTES, body("activity"), Landing::Header(1));
        let want = json(
            r#"["brand", "future", {"block": "activity", "form": "board"}, "space",
                {"toggle": "notes"}, "office", "layouts"]"#,
        );
        assert_eq!(file["header"], want);
        assert_eq!(file["body"]["row"].as_array().unwrap().len(), 2);
        // One of several tabs, at the end.
        let file = dropped(NOTES, body("memory"), Landing::Header(5));
        assert_eq!(file["header"][6], "memory");
        assert_eq!(file["body"]["row"][1]["tabs"], json(r#"["files"]"#));
        // An item of the header to another place in it.
        let file = dropped(NOTES, Piece::Header(1), Landing::Header(5));
        let want =
            json(r#"["brand", "future", {"toggle": "notes"}, "office", "layouts", "space"]"#);
        assert_eq!(file["header"], want);
        let file = dropped(NOTES, Piece::Header(3), Landing::Header(0));
        assert_eq!(file["header"][0], "office");
        assert_eq!(file["header"].as_array().unwrap().len(), 6);
        // And a block's item into the body.
        let file = dropped(NOTES, Piece::Header(3), beside("#notes", Edge::Top));
        assert_eq!(file["body"]["row"][1]["column"][0], "office");
        let want = json(r#"["brand", "future", "space", {"toggle": "notes"}, "layouts"]"#);
        assert_eq!(file["header"], want);
    }

    /// #940: a file without a header gets the one it shows as a list of its own once an item
    /// of it moves.
    #[test]
    fn a_file_without_a_header_gets_the_one_it_shows() {
        let text = r#"{"body": {"row": ["panes", {"id": "right", "block": "files"}]}}"#;
        let shown = parse("x", text).layout.unwrap().header;
        let update = shown.iter().position(|item| *item == HeaderItem::Update).unwrap();
        let out = arrange("x", text, &Piece::Header(update), &Landing::Remove).unwrap();
        assert_eq!(keys(&json(&out)), ["body", "header"]);
        let mut want = shown;
        want.remove(update);
        assert_eq!(parse("x", &out).layout.unwrap().header, want);
        assert!(want.contains(&HeaderItem::Toggle("right".into())), "{want:?}");
    }

    /// #940: Remove takes the piece out, and what that empties goes with it: a row or a column
    /// left with one child gives it its place, with the line's own keys.
    #[test]
    fn a_removed_piece_takes_what_it_empties_with_it() {
        let file = dropped(NOTES, body("activity"), Landing::Remove);
        assert_eq!(file["body"]["row"].as_array().unwrap().len(), 2);
        let file = dropped(NOTES, Piece::Header(3), Landing::Remove);
        assert!(!file["header"].as_array().unwrap().contains(&"office".into()));
        // The last tab takes its node along.
        let one = NOTES.replace(r#"["files", "memory"]"#, r#"["files"]"#);
        let file = dropped(&one, body("files"), Landing::Remove);
        assert_eq!(file["body"]["row"][1]["id"], "act");
        // Beside a node and out again: the node has its place back, and its keys.
        let both = arrange("notes", NOTES, &body("memory"), &beside("#act", Edge::Top)).unwrap();
        assert!(json(&both)["body"]["row"][2].get("column").is_some());
        let file = dropped(&both, body("memory"), Landing::Remove);
        let want = json(r#"{"block": "activity", "form": "board", "size": 260, "id": "act"}"#);
        assert_eq!(file["body"]["row"][2], want);
        // A size along the line that is gone goes with the line.
        let tall = r#"{"body": {"row": ["panes",
            {"column": [{"block": "files", "size": 120}, "memory"], "size": 300}]}}"#;
        let file = dropped(tall, body("memory"), Landing::Remove);
        assert_eq!(file["body"]["row"][1], json(r#"{"block": "files", "size": 300}"#));
    }

    /// #940: where a block lands it is placed once: a second place of it there goes.
    #[test]
    fn a_second_place_of_the_block_goes_where_it_lands() {
        let twice = NOTES.replace(r#""office", "layouts""#, r#""activity", "files", "layouts""#);
        // The header's Activity into the body, which has one: the drop is its place.
        let file = dropped(&twice, Piece::Header(3), beside("body.row[0]", Edge::Right));
        assert_eq!(
            file["body"]["row"],
            json(
                r#"[{"row": ["panes", "activity"]},
                    {"id": "notes", "tabs": ["files", "memory"], "size": 300, "mine": 1}]"#
            )
        );
        assert!(!file["header"].as_array().unwrap().contains(&"activity".into()));
        // The body's Files into the header, which has one.
        let file = dropped(&twice, body("files"), Landing::Header(0));
        let want = json(
            r#"["files", "brand", "future", "space", {"toggle": "notes"}, "activity", "layouts"]"#,
        );
        assert_eq!(file["header"], want);
        assert_eq!(file["body"]["row"][1]["tabs"], json(r#"["memory"]"#));
    }

    /// #940: what the parser would refuse, or would not draw, is no drop: the preview asks
    /// `check`, and `arrange` writes nothing.
    #[test]
    fn a_drop_the_layout_cannot_take_is_refused() {
        let lists = r#"{"header": ["brand", "layouts"], "body": {"row": [
            {"id": "left", "stack": ["tabs", "workspaces"]}, "panes",
            {"id": "notes", "tabs": ["files", "memory"]}, "activity"]}}"#;
        let layout = parse("x", lists).layout.unwrap();
        let cases = [
            (body("files"), onto("#left"), "Files cannot share that place"),
            (body("tabs"), onto("#notes"), "Tabs cannot share that place"),
            (body("tabs"), onto("body.row[3]"), "Tabs cannot share that place"),
            (body("files"), onto("body.row[1]"), "Files cannot share that place"),
            (body("panes"), onto("#notes"), "Panes cannot share that place"),
            (body("activity"), onto("body.row[3]"), "Activity is there already"),
            (body("activity"), beside("body.row[3]", Edge::Left), "Activity is there already"),
            (body("panes"), Landing::Header(0), "the panes stay in the body"),
            (body("panes"), Landing::Remove, "the panes stay in the body"),
            (Piece::Header(0), beside("#notes", Edge::Left), "Home stays in the header"),
            (Piece::Header(0), onto("#notes"), "Home stays in the header"),
            (Piece::Header(1), Landing::Remove, "the Layouts menu stays in the header"),
            (body("office"), Landing::Remove, "that block is no longer there"),
            (Piece::Header(2), Landing::Remove, "that block is no longer there"),
            (body("files"), beside("#nope", Edge::Left), "that block is no longer there"),
            (body("files"), beside("body", Edge::Left), "that block is no longer there"),
        ];
        // #996: the editor is in the body only, a place of its own.
        let ide = r#"{"body": {"row": [{"id": "notes", "tabs": ["files"]}, "editor", "panes"]}}"#;
        let with_editor = parse("x", ide).layout.unwrap();
        for (piece, to, why) in [
            (body("editor"), Landing::Header(0), "the editor stays in the body"),
            (body("editor"), onto("#notes"), "Editor cannot share that place"),
            (body("files"), onto("body.row[1]"), "Files cannot share that place"),
            (body("editor"), onto("body.row[2]"), "Editor cannot share that place"),
        ] {
            assert_eq!(check(&with_editor, &piece, &to).unwrap_err().0, why, "{piece:?} {to:?}");
        }
        assert!(check(&with_editor, &body("editor"), &beside("#notes", Edge::Bottom)).is_ok());
        // The only tab of a node, beside that node: it would move nowhere.
        let one = r#"{"body": {"row": ["panes", {"id": "one", "tabs": ["files"], "mine": 1}]}}"#;
        let alone = parse("x", one).layout.unwrap();
        let to = beside("#one", Edge::Left);
        let why = check(&alone, &body("files"), &to).unwrap_err().0;
        assert_eq!(why, "Files is there already");
        for (piece, to, why) in cases {
            assert_eq!(check(&layout, &piece, &to).unwrap_err().0, why, "{piece:?} {to:?}");
            assert_eq!(arrange("x", lists, &piece, &to).unwrap_err().0, why);
        }
        // What stays possible beside them.
        for (piece, to) in [
            (body("files"), beside("#left", Edge::Bottom)),
            (body("workspaces"), beside("#notes", Edge::Top)),
            (body("activity"), onto("#notes")),
            (Piece::Header(0), Landing::Remove),
            (Piece::Header(1), Landing::Header(0)),
        ] {
            assert_eq!(check(&layout, &piece, &to), Ok(()), "{piece:?} {to:?}");
            dropped(lists, piece, to);
        }
        // A text that no longer reads is left alone.
        let broken = arrange("x", "{", &body("files"), &Landing::Remove).unwrap_err();
        assert!(broken.0.starts_with("not JSON at line 1"), "{broken}");
    }

    /// #940: a drop whose result the parser refuses (here: nested too deep) is not written.
    #[test]
    fn a_drop_nested_too_deep_is_refused() {
        let deep = r#"{"body": {"row": ["panes", "sftp", {"column": ["tabs", {"row":
            ["workspaces", {"row": ["account", {"row": ["memory", {"row": ["files",
            {"row": ["activity", "office"]}]}]}]}]}]}]}}"#;
        let layout = parse("x", deep).layout.unwrap();
        let office = layout.way_to(&Block::Office).last().unwrap().key.clone();
        let to = beside(&office, Edge::Right);
        assert_eq!(check(&layout, &body("sftp"), &to), Ok(()));
        let refused = arrange("x", deep, &body("sftp"), &to).unwrap_err();
        assert!(refused.0.ends_with("nested deeper than 8"), "{refused}");
        // On its middle, it fits.
        dropped(deep, body("sftp"), onto(&office));
    }

    /// A drop where the piece is already changes nothing, the text's spacing included.
    #[test]
    fn a_drop_that_changes_nothing_leaves_the_text() {
        for to in [Landing::Header(1), Landing::Header(2)] {
            assert_eq!(arrange("notes", NOTES, &Piece::Header(1), &to).unwrap(), NOTES);
        }
        assert_eq!(arrange("notes", NOTES, &body("memory"), &onto("#notes")).unwrap(), NOTES);
        // An item before or after itself, past one the parser left out.
        let future = r#"{"header": ["brand", "future", "space", "layouts"], "body": "panes"}"#;
        for to in [Landing::Header(0), Landing::Header(1)] {
            assert_eq!(arrange("f", future, &Piece::Header(0), &to).unwrap(), future);
        }
        // A file without a header: the one it shows is not written for a drop that moves nothing.
        let bare = r#"{"body": {"row": ["panes", "files"]}}"#;
        for to in [Landing::Header(1), Landing::Header(2)] {
            assert_eq!(arrange("bare", bare, &Piece::Header(1), &to).unwrap(), bare);
        }
    }

    /// #940: Arrange on the default works on a copy of it under a name of its own, with the
    /// sidebar and the panel as this device has them, so it starts without a jump.
    #[test]
    fn the_defaults_copy_is_the_default_under_another_name() {
        let copy = default_copy("My layout", (220.0, true), (300.0, false));
        let copy = parse("my-layout", &copy).layout.unwrap();
        let default = crate::window_layout::default_layout();
        assert_eq!(copy.name, "My layout");
        assert_eq!((copy.header, copy.body), (default.header, default.body));
        let mine = nodes(&default_copy("Mine", (264.0, false), (410.0, true)));
        let side = |id: &str| {
            let node = mine.iter().find(|n| n.id.as_deref() == Some(id)).unwrap();
            (node.size, node.hidden)
        };
        assert_eq!(side("left"), (Some(264.0), true));
        assert_eq!(side("right"), (Some(410.0), false));
    }

    #[test]
    fn a_byte_order_mark_is_read_past() {
        let text = format!("\u{feff}{}", r#"{"body":{"row":["panes","files"]}}"#);
        let out = change("x", &text, "body.row[1]", Change::Hidden(true)).unwrap();
        assert!(nodes(&out)[1].hidden);
    }
}
