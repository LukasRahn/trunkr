//! Layouts (#940): how the main window is cut into blocks and where each block goes, as a file
//! the user or an agent writes in the data folder's `layouts/`, or the built-in default
//! ([`DEFAULT_JSON`], today's window). UI-free: the app draws the window from a [`Layout`]
//! (`workspace/areas.rs`), and [`fit_line`] is the one rule that sizes a row or a column of it.
//!
//! A file is read as a theme file is (`theme_file`): what would break the window (no panes, the
//! panes twice or where they could hide, too deep, too large, a value of the wrong kind) refuses
//! it with one short line naming where; what a newer version may know (a key, a block, a form)
//! warns and loads.

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::floating::{self, Side, Third};
use crate::layout_look::{self, Frame, Look, Paint};
use crate::theme_file::{MAX_WARNINGS, Problem, cut, shown, unknown};
use crate::theme_style::Style;

/// The largest layout file read; a larger one is refused from its size alone.
pub const MAX_BYTES: u64 = 262_144;
/// How deep the body's nodes may nest (the body itself is 1).
pub const MAX_DEPTH: usize = 8;
/// How many nodes, blocks and header items a layout has at most.
pub const MAX_NODES: usize = 64;
/// The largest `size` of a node, in pixels: a larger one is read as this.
pub const MAX_SIZE: f32 = 10_000.0;
/// The ids the app draws as the sidebar and the side panel, which hide and take their stored
/// widths: never the id of a node that holds the panes.
pub const SIDE_COLUMNS: [&str; 2] = ["left", "right"];

/// The built-in default layout: today's window. Its `left` and `right` keep the config's `ui` keys
/// (`sidebarWidth`, `knowledgePanelWidth` and the rest), which the app reads in their place.
pub const DEFAULT_JSON: &str = r#"{
  "name": "Default",
  "header": [{"toggle": "left"}, "brand", "newTab", "update", "space", "activity",
             "office", "sftp", "forwards", "smoke", "layouts", {"toggle": "right"}],
  "body": {"row": [
    {"id": "left", "stack": ["tabs", "workspaces", "account"], "size": 220, "hideBelow": 800},
    "panes",
    {"id": "right", "tabs": ["memory", "files", "activity"], "size": 300, "hidden": true,
     "hideBelow": 800}
  ]}
}"#;

/// A building block of the window.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    /// The active tab's panes. Exactly once in every layout's body.
    Panes,
    Tabs,
    Workspaces,
    Account,
    Memory,
    Files,
    Activity,
    Office,
    Sftp,
    Forwards,
    Smoke,
    Prompts,
    /// The files opened from Files, one tab each (#996): where they show instead of over the
    /// panes. In the body only.
    Editor,
    /// A mod's view (#941), by the mod's id.
    Mod(String),
}

const BUILT_IN: [(&str, Block); 13] = [
    ("panes", Block::Panes),
    ("tabs", Block::Tabs),
    ("workspaces", Block::Workspaces),
    ("account", Block::Account),
    ("memory", Block::Memory),
    ("files", Block::Files),
    ("activity", Block::Activity),
    ("office", Block::Office),
    ("sftp", Block::Sftp),
    ("forwards", Block::Forwards),
    ("smoke", Block::Smoke),
    ("prompts", Block::Prompts),
    ("editor", Block::Editor),
];

impl Block {
    /// As a layout file names it.
    pub fn id(&self) -> String {
        match self {
            Block::Mod(id) => format!("mod:{id}"),
            block => BUILT_IN.iter().find(|(_, b)| b == block).map_or("", |(id, _)| *id).to_owned(),
        }
    }

    /// The block a layout file names `id`; `None` for one this version does not know.
    pub fn from_id(id: &str) -> Option<Block> {
        if let Some(name) = id.strip_prefix("mod:") {
            let ok = (1..=64).contains(&name.len())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            return ok.then(|| Block::Mod(name.to_owned()));
        }
        BUILT_IN.iter().find(|(k, _)| *k == id).map(|(_, b)| b.clone())
    }

    /// What its header button does without an `open`: today's drop-down for Activity, the port
    /// forwards, the smoke tests and the account; the others show where the layout placed them.
    pub fn default_open(&self) -> Open {
        match self {
            Block::Activity | Block::Forwards | Block::Smoke | Block::Account => Open::Drop,
            _ => Open::Place,
        }
    }

    /// Whether a pane can show it (#940): every block but the panes, the tabs and the account.
    pub fn can_be_pane(&self) -> bool {
        !matches!(self, Block::Panes | Block::Tabs | Block::Account | Block::Editor)
    }

    /// As a tip names it: `Show Files & Memory`.
    pub fn name(&self) -> String {
        let name = match self {
            Block::Panes => "Panes",
            Block::Tabs => "Tabs",
            Block::Workspaces => "Workspaces",
            Block::Account => "Account",
            Block::Memory => "Memory",
            Block::Files => "Files",
            Block::Activity => "Activity",
            Block::Office => "Office",
            Block::Sftp => "SFTP",
            Block::Forwards => "Port forwards",
            Block::Smoke => "Smoke tests",
            Block::Prompts => "Prompts",
            Block::Editor => "Editor",
            Block::Mod(id) => id,
        };
        name.to_owned()
    }
}

/// A block's second form: Activity's agents as cards in columns by state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Board,
}

/// What a header button of a block does when clicked (`open`): show the block where the layout
/// placed it, drop it down over the panes, or open its window (the Office and SFTP only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    Place,
    Drop,
    Window,
}

/// A block where a layout puts it, with what the file says about it there.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub block: Block,
    pub form: Option<Form>,
    pub open: Option<Open>,
}

impl Place {
    pub fn of(block: Block) -> Place {
        Place { block, form: None, open: None }
    }

    /// The leaf fields a pane of it carries: `block`, and `form` (`null` for none).
    pub fn leaf_fields(&self) -> Map<String, Value> {
        let form = match self.form {
            Some(Form::Board) => Value::from("board"),
            None => Value::Null,
        };
        Map::from_iter([("block".to_owned(), self.block.id().into()), ("form".to_owned(), form)])
    }

    /// What its header button does: the file's `open`, else the block's own.
    pub fn open_now(&self) -> Open {
        self.open.unwrap_or_else(|| self.block.default_open())
    }
}

/// An item of the header (the title bar), left to right.
#[derive(Clone, Debug, PartialEq)]
pub enum HeaderItem {
    /// The brand, which opens Home.
    Brand,
    /// The + of a new tab.
    NewTab,
    /// The update pill and the screenshot mode chip.
    Update,
    /// The free stretch that moves the window, where the cat walks.
    Space,
    /// The layouts menu.
    Layouts,
    /// The button that shows or hides the body's node of this id.
    Toggle(String),
    /// A block's header form.
    Block(Place),
}

/// What a node of the body is.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Block(Place),
    /// Side by side, each child its own card, a divider between them.
    Row(Vec<Node>),
    /// The same, stacked.
    Column(Vec<Node>),
    /// Blocks at one place, one shown, a tab bar on top.
    Tabs(Vec<Place>),
    /// Blocks in one card, one under the other, scrolling together.
    Stack(Vec<Place>),
}

/// A node of the body.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub kind: Kind,
    /// A name for a toggle, a key and an agent's answers.
    pub id: Option<String>,
    /// Its width in a row or its height in a column, in pixels; `None` grows.
    pub size: Option<f32>,
    /// Toggled off.
    pub hidden: bool,
    /// The window width under which it steps aside.
    pub hide_below: Option<f32>,
    /// What the app keeps its state this run by: its id after `#` (`#right`), else where the file
    /// has it (`body.row[2]`), so an id never meets a path.
    pub key: String,
    /// Where the file has it (`body.row[2]`), which an edit of the file finds it by
    /// ([`crate::layout_edit`]).
    pub path: String,
    /// What its `look` sets (#1022).
    pub look: Look,
    /// The blocks that float over it (#1023), in the file's order: the last over the others.
    pub floats: Vec<Float>,
}

/// A block that floats over its node's area at an edge (#1023), as the file's `float` has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Float {
    /// The block, as a node of its own: its key and path (`body.float[0]`) are what a drag
    /// writes its new place by.
    pub node: Node,
    pub side: Side,
    pub third: Third,
    pub width: f32,
    pub height: f32,
    /// A drawer: only this many pixels show at its edge until the pointer is on it.
    pub peek: Option<f32>,
}

impl Layout {
    /// Every look's picture (#1090) with where the file has it, for the app to read and check.
    pub fn pictures_mut(&mut self) -> Vec<(String, &mut Option<Paint>)> {
        fn node<'a>(n: &'a mut Node, out: &mut Vec<(String, &'a mut Option<Paint>)>) {
            if matches!(n.look.background, Some(Paint::Image(_))) {
                out.push((format!("{}.look.background", n.path), &mut n.look.background));
            }
            for f in &mut n.floats {
                node(&mut f.node, out);
            }
            if let Kind::Row(children) | Kind::Column(children) = &mut n.kind {
                for c in children {
                    node(c, out);
                }
            }
        }
        let mut out = Vec::new();
        if matches!(self.look.background, Some(Paint::Image(_))) {
            out.push(("look.background".to_owned(), &mut self.look.background));
        }
        if matches!(self.frame.background, Some(Paint::Image(_))) {
            out.push(("frame.background".to_owned(), &mut self.frame.background));
        }
        node(&mut self.body, &mut out);
        out
    }
}

impl Float {
    /// The block it holds.
    pub fn place(&self) -> &Place {
        match &self.node.kind {
            Kind::Block(place) => place,
            _ => unreachable!("a float holds a block"),
        }
    }
}

/// What a layout puts in place of a built-in part (#1023): each a mod's id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// Shows every notification.
    pub notifications: Option<String>,
    /// Opens on a right-click in a terminal.
    pub terminal_menu: Option<String>,
    /// Asked in this order about a link clicked in a terminal; each handles it or passes.
    pub links: Vec<String>,
    /// Shows the side panel's Activity (#1064).
    pub activity: Option<String>,
}

/// A layout as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// What Settings and the menu show: the file's `name`, else its id.
    pub name: String,
    pub header: Vec<HeaderItem>,
    /// Where the file's `header` has each of them, by its place in that list; empty while the
    /// file has no `header` and the default's is used ([`crate::layout_edit`]).
    pub header_at: Vec<usize>,
    pub body: Node,
    /// The file's own `look` (#1022): the root's, over which every node's goes.
    pub look: Look,
    /// How the panes' block frames each pane (#1022).
    pub frame: Frame,
    /// The mods in place of built-in parts (#1023).
    pub parts: Parts,
}

impl Layout {
    /// Whether the layout has `block`, in the body or as a header item.
    pub fn has(&self, block: &Block) -> bool {
        self.places(block)
            || self
                .header
                .iter()
                .any(|item| matches!(item, HeaderItem::Block(p) if p.block == *block))
    }

    /// The layout with `blocks` taken out of its body (#940): a block a pane shows takes no room in
    /// its place. A tabs or stack node keeps its other blocks and goes with its last; every other
    /// node keeps its key, so what the app keeps of it this run stays.
    pub fn without(&self, blocks: &[Block]) -> Layout {
        fn keep(node: &Node, blocks: &[Block]) -> Option<Node> {
            let rest = |places: &[Place]| -> Vec<Place> {
                places.iter().filter(|p| !blocks.contains(&p.block)).cloned().collect()
            };
            let floats = node.floats.iter().filter(|f| !blocks.contains(&f.place().block)).cloned();
            let floats = floats.collect();
            let kind = match &node.kind {
                Kind::Block(p) if blocks.contains(&p.block) => return None,
                Kind::Block(p) => Kind::Block(p.clone()),
                Kind::Row(c) => Kind::Row(c.iter().filter_map(|n| keep(n, blocks)).collect()),
                Kind::Column(c) => Kind::Column(c.iter().filter_map(|n| keep(n, blocks)).collect()),
                Kind::Tabs(p) => Kind::Tabs(rest(p)),
                Kind::Stack(p) => Kind::Stack(rest(p)),
            };
            if let Kind::Tabs(p) | Kind::Stack(p) = &kind
                && p.is_empty()
            {
                return None;
            }
            Some(Node { kind, floats, ..node.clone() })
        }
        let mut out = self.clone();
        // The panes are never a pane's block, so the body, which holds them, always stays.
        if let Some(body) = keep(&self.body, blocks) {
            out.body = body;
        }
        out
    }

    /// Whether the body places `block` anywhere.
    pub fn places(&self, block: &Block) -> bool {
        self.place(block).is_some()
    }

    /// Whether the layout names mod `id` anywhere it shows one (#1027): as a block of the body or
    /// a float, as the panes' header (`frame.header`), or in a built-in part's place (`parts`).
    pub fn names_mod(&self, id: &str) -> bool {
        let parts = &self.parts;
        self.places(&Block::Mod(id.to_owned()))
            || self.frame.header.as_ref().is_some_and(|h| h.id == id)
            || parts.notifications.as_deref() == Some(id)
            || parts.activity.as_deref() == Some(id)
            || parts.terminal_menu.as_deref() == Some(id)
            || parts.links.iter().any(|l| l == id)
    }

    /// Where the body places `block`, with what the file says about it there.
    pub fn place(&self, block: &Block) -> Option<&Place> {
        fn walk<'a>(node: &'a Node, block: &Block) -> Option<&'a Place> {
            let floating = node.floats.iter().map(Float::place).find(|p| p.block == *block);
            floating.or_else(|| match &node.kind {
                Kind::Block(p) => (p.block == *block).then_some(p),
                Kind::Row(c) | Kind::Column(c) => c.iter().find_map(|n| walk(n, block)),
                Kind::Tabs(p) | Kind::Stack(p) => p.iter().find(|p| p.block == *block),
            })
        }
        walk(&self.body, block)
    }

    /// Whether the layout gives mod `id` a place that this version draws (#1198). Not one listed
    /// in a tabs or stack node or in `parts.links`, which draw no mod; as the notifications or
    /// Activity only if it `may_replace` them.
    pub fn shows_mod(&self, id: &str, may_replace: bool) -> bool {
        let parts = &self.parts;
        let way = self.way_to(&Block::Mod(id.to_owned()));
        way.last().is_some_and(|node| matches!(node.kind, Kind::Block(_)))
            || self.frame.header.as_ref().is_some_and(|h| h.id == id)
            || parts.terminal_menu.as_deref() == Some(id)
            || may_replace
                && [&parts.notifications, &parts.activity].iter().any(|p| p.as_deref() == Some(id))
    }

    /// The body's node named `id`.
    pub fn node(&self, id: &str) -> Option<&Node> {
        find(&self.body, id)
    }

    /// Every node of the body, the body first, each before its children.
    pub fn nodes(&self) -> Vec<&Node> {
        fn walk<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
            out.push(node);
            out.extend(node.floats.iter().map(|f| &f.node));
            if let Kind::Row(c) | Kind::Column(c) = &node.kind {
                c.iter().for_each(|n| walk(n, out));
            }
        }
        let mut out = Vec::new();
        walk(&self.body, &mut out);
        out
    }

    /// The nodes from the body down to the one that places `block`, that one last (a float's own
    /// for a block that floats, after the node it floats over); empty when the body places it
    /// nowhere.
    pub fn way_to(&self, block: &Block) -> Vec<&Node> {
        fn walk<'a>(node: &'a Node, block: &Block, way: &mut Vec<&'a Node>) -> bool {
            way.push(node);
            if let Some(float) = node.floats.iter().find(|f| f.place().block == *block) {
                way.push(&float.node);
                return true;
            }
            let found = match &node.kind {
                Kind::Block(p) => p.block == *block,
                Kind::Tabs(p) | Kind::Stack(p) => p.iter().any(|p| p.block == *block),
                Kind::Row(c) | Kind::Column(c) => c.iter().any(|n| walk(n, block, way)),
            };
            if !found {
                way.pop();
            }
            found
        }
        let mut way = Vec::new();
        walk(&self.body, block, &mut way);
        way
    }

    /// Where a mod's tab shows in this layout, as its card says it (#993): mods ride in the tabs
    /// node that holds Activity, after it. A side panel is named by its side of the panes.
    pub fn mod_place(&self) -> &'static str {
        let way = self.way_to(&Block::Activity);
        if !way.last().is_some_and(|n| matches!(n.kind, Kind::Tabs(_))) {
            return NO_MOD_PLACE;
        }
        // A tabs node straight in the body's row: a panel at one side of the panes.
        if let (Kind::Row(row), Some(panel)) = (&self.body.kind, way.get(1)) {
            let at = |key: &str| row.iter().position(|n| n.key == key);
            let panes = self.way_to(&Block::Panes);
            if let (Some(mine), Some(theirs)) =
                (at(&panel.key), panes.get(1).and_then(|n| at(&n.key)))
                && way.len() == 2
            {
                return if mine < theirs {
                    "Tab in the left panel"
                } else {
                    "Tab in the right panel"
                };
            }
        }
        "Tab beside Activity"
    }

    /// Whether the node `id` comes before the panes, reading the body left to right and top
    /// down: its toggle shows a left column's mark, else a right one's.
    pub fn before_panes(&self, id: &str) -> bool {
        fn walk(node: &Node, id: &str) -> Option<bool> {
            if node.id.as_deref() == Some(id) {
                return Some(true);
            }
            match &node.kind {
                Kind::Block(p) if p.block == Block::Panes => Some(false),
                Kind::Row(c) | Kind::Column(c) => c.iter().find_map(|n| walk(n, id)),
                _ => None,
            }
        }
        walk(&self.body, id).unwrap_or(false)
    }
}

fn find<'a>(node: &'a Node, id: &str) -> Option<&'a Node> {
    if node.id.as_deref() == Some(id) {
        return Some(node);
    }
    match &node.kind {
        Kind::Row(c) | Kind::Column(c) => c.iter().find_map(|n| find(n, id)),
        _ => None,
    }
}

/// A layout file as read: refused with the first problem, or good; what a newer version may know
/// warns but refuses nothing.
#[derive(Debug)]
pub struct Parsed {
    pub layout: Result<Layout, Problem>,
    pub warnings: Vec<Problem>,
}

/// The built-in default layout.
pub fn default_layout() -> Layout {
    parse("default", DEFAULT_JSON).layout.expect("the default layout reads")
}

/// Reads the text of the layout file `<id>.json`.
pub fn parse(id: &str, text: &str) -> Parsed {
    let mut read = Read::default();
    let layout = layout(id, text.strip_prefix('\u{feff}').unwrap_or(text), &mut read);
    let mut warnings = read.warnings;
    if warnings.len() > MAX_WARNINGS {
        let more = warnings.len() - MAX_WARNINGS;
        warnings.truncate(MAX_WARNINGS);
        warnings.push(Problem(format!("and {more} more")));
    }
    Parsed { layout, warnings }
}

/// What reading a file has met so far.
#[derive(Default)]
struct Read {
    warnings: Vec<Problem>,
    nodes: usize,
    panes: usize,
    /// The blocks the body placed, so a second place of one is dropped.
    blocks: HashSet<Block>,
    ids: HashSet<String>,
    /// The panes' `frame`, as their block has it.
    frame: Frame,
}

impl Read {
    fn warn(&mut self, text: String) {
        self.warnings.push(Problem(text));
    }

    /// One more node at `path`: refused past [`MAX_NODES`].
    fn count(&mut self, path: &str) -> Result<(), Problem> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Problem(format!("{path}: more than {MAX_NODES} nodes")));
        }
        Ok(())
    }
}

fn layout(id: &str, text: &str, read: &mut Read) -> Result<Layout, Problem> {
    if text.len() as u64 > MAX_BYTES {
        return Err(Problem("larger than 256 KB".into()));
    }
    // Where, not serde's sentence: the problem is a toast's line too.
    let not_json =
        |e: serde_json::Error| format!("not JSON at line {}, column {}", e.line(), e.column());
    let value: Value = serde_json::from_str(text).map_err(|e| Problem(not_json(e)))?;
    let Value::Object(top) = value else {
        return Err(Problem("a layout file is one JSON object".into()));
    };
    let name = match top.get("name") {
        None => id.to_owned(),
        Some(Value::String(name)) if name.trim().is_empty() => id.to_owned(),
        // The menu, a card and a toast show it: one short line, whatever the file holds.
        Some(Value::String(name)) => cut(crate::sftp::visible_name(name.trim())),
        Some(other) => return Err(Problem(format!("name: {} is not a text", shown(other)))),
    };
    for key in top.keys() {
        if !matches!(
            key.as_str(),
            "name" | "header" | "body" | "look" | "parts" | crate::shipped::FROM
        ) {
            read.warnings.push(unknown(key));
        }
    }
    let look = match top.get("look") {
        Some(v) => layout_look::read(v, "look", true, &mut read.warnings)?,
        None => Look::default(),
    };
    let no_panes = || Problem("body: no \"panes\" in the body".into());
    let body = top.get("body").ok_or_else(|| Problem("no \"body\"".into()))?;
    let body = node(body, "body", 1, read)?.ok_or_else(no_panes)?;
    if read.panes == 0 {
        return Err(no_panes());
    }
    let (header, header_at) = match top.get("header") {
        // The default's own, without the toggles of nodes this body does not have.
        None => {
            let own = default_layout().header.into_iter().filter(|item| match item {
                HeaderItem::Toggle(id) => find(&body, id).is_some_and(|node| !holds_panes(node)),
                _ => true,
            });
            (own.collect(), Vec::new())
        }
        Some(v) => header(v, &body, read)?,
    };
    let frame = std::mem::take(&mut read.frame);
    let parts = match top.get("parts") {
        Some(v) => parts(v, read)?,
        None => Parts::default(),
    };
    Ok(Layout { name, header, header_at, body, look, frame, parts })
}

/// The node at `path`; `None` when it is dropped with a warning.
fn node(v: &Value, path: &str, depth: usize, read: &mut Read) -> Result<Option<Node>, Problem> {
    if depth > MAX_DEPTH {
        return Err(Problem(format!("{path}: nested deeper than {MAX_DEPTH}")));
    }
    read.count(path)?;
    let obj = match v {
        Value::String(_) => return Ok(body_block(v, path, read)?.map(|p| keyed(leaf(p), path))),
        Value::Object(obj) => obj,
        other => return Err(Problem(format!("{path}: {} is not a block or a node", shown(other)))),
    };
    if obj.contains_key("block") {
        let Some(place) = body_block(v, path, read)? else { return Ok(None) };
        let mut node = leaf(place);
        if let (Some(v), Kind::Block(p)) = (obj.get("frame"), &node.kind) {
            let at = format!("{path}.frame");
            if p.block == Block::Panes {
                read.frame = layout_look::read_frame(v, &at, &mut read.warnings)?;
            } else {
                read.warn(format!("{at}: only the panes' block has a frame"));
            }
        }
        props(&mut node, obj, path, read, &["block", "form", "open", "frame"])?;
        return Ok(Some(keyed(node, path)));
    }
    let kinds: Vec<&str> =
        ["row", "column", "tabs", "stack"].into_iter().filter(|k| obj.contains_key(*k)).collect();
    let [key] = kinds[..] else {
        let what = "a node is a block or has one of row, column, tabs, stack";
        return Err(Problem(format!("{path}: {what}")));
    };
    let Some(list) = obj[key].as_array() else {
        return Err(Problem(format!("{path}.{key}: {} is not a list", shown(&obj[key]))));
    };
    let kind = match key {
        "row" | "column" => {
            let mut children = Vec::new();
            for (i, child) in list.iter().enumerate() {
                let at = format!("{path}.{key}[{i}]");
                children.extend(node(child, &at, depth + 1, read)?);
            }
            if key == "row" { Kind::Row(children) } else { Kind::Column(children) }
        }
        _ => {
            let mut places = Vec::new();
            for (i, item) in list.iter().enumerate() {
                let at = format!("{path}.{key}[{i}]");
                read.count(&at)?;
                let is_block = item.is_string() || item.get("block").is_some();
                if !is_block {
                    let what = format!("{key} hold blocks only");
                    return Err(Problem(format!("{at}: {} is not a block; {what}", shown(item))));
                }
                let Some(place) = place(item, &at, &mut read.blocks, &mut read.warnings)? else {
                    continue;
                };
                if matches!(place.block, Block::Panes | Block::Editor) {
                    let id = place.block.id();
                    return Err(Problem(format!("{at}: \"{id}\" cannot be in {key}")));
                }
                extra_keys(item, &at, read);
                places.push(place);
            }
            if key == "tabs" { Kind::Tabs(places) } else { Kind::Stack(places) }
        }
    };
    let empty = match &kind {
        Kind::Row(c) | Kind::Column(c) => c.is_empty(),
        Kind::Tabs(p) | Kind::Stack(p) => p.is_empty(),
        Kind::Block(_) => false,
    };
    if empty {
        read.warn(format!("{path}: nothing is left in it"));
        return Ok(None);
    }
    let mut node = leaf_of(kind);
    props(&mut node, obj, path, read, &[key])?;
    Ok(Some(keyed(node, path)))
}

/// `node` with its key (`#` and its id, else `path`) and its path.
fn keyed(mut node: Node, path: &str) -> Node {
    node.key = node.id.as_ref().map_or_else(|| path.to_owned(), |id| format!("#{id}"));
    node.path = path.to_owned();
    node
}

fn leaf(place: Place) -> Node {
    leaf_of(Kind::Block(place))
}

fn leaf_of(kind: Kind) -> Node {
    Node {
        kind,
        id: None,
        size: None,
        hidden: false,
        hide_below: None,
        key: String::new(),
        path: String::new(),
        look: Look::default(),
        floats: Vec::new(),
    }
}

/// A block placed in the body: `panes` counted (twice is refused), any other block dropped with a
/// warning when the body has it already.
fn body_block(v: &Value, path: &str, read: &mut Read) -> Result<Option<Place>, Problem> {
    let place = place(v, path, &mut read.blocks, &mut read.warnings)?;
    if place.as_ref().is_some_and(|p| p.block == Block::Panes) {
        read.panes += 1;
        if read.panes > 1 {
            return Err(Problem(format!("{path}: \"panes\" appears twice")));
        }
    }
    Ok(place)
}

/// The block `v` names (a string, or an object with `block`), its `form` and `open`. `None`: a
/// block this version does not know, or one `seen` has already, dropped with a warning. `panes`
/// is never in `seen`: its places are counted by the caller.
fn place(
    v: &Value,
    path: &str,
    seen: &mut HashSet<Block>,
    warnings: &mut Vec<Problem>,
) -> Result<Option<Place>, Problem> {
    let (id, obj) = match v {
        Value::String(id) => (id.as_str(), None),
        Value::Object(obj) => match obj.get("block") {
            Some(Value::String(id)) => (id.as_str(), Some(obj)),
            Some(other) => {
                return Err(Problem(format!("{path}.block: {} is not a block id", shown(other))));
            }
            None => return Err(Problem(format!("{path}: {} is not a block", shown(v)))),
        },
        other => return Err(Problem(format!("{path}: {} is not a block", shown(other)))),
    };
    let named = cut(crate::sftp::visible_name(id));
    let Some(block) = Block::from_id(id) else {
        warnings.push(Problem(format!("{path}: no block \"{named}\"")));
        return Ok(None);
    };
    let mut place = Place::of(block);
    if let Some(obj) = obj {
        if let Some(open) = obj.get("open") {
            let parsed = match open.as_str() {
                Some("place") => Open::Place,
                Some("drop") => Open::Drop,
                Some("window") => Open::Window,
                _ => {
                    let what = "is not place, drop or window";
                    return Err(Problem(format!("{path}.open: {} {what}", shown(open))));
                }
            };
            if parsed == Open::Window && !matches!(place.block, Block::Office | Block::Sftp) {
                let what = "only office and sftp have a window";
                warnings.push(Problem(format!("{path}.open: {what}")));
            } else {
                place.open = Some(parsed);
            }
        }
        if let Some(form) = obj.get("form") {
            match (form.as_str(), &place.block) {
                (Some("board"), Block::Activity) => place.form = Some(Form::Board),
                _ => {
                    let what = format!("is not a form of \"{named}\"");
                    warnings.push(Problem(format!("{path}.form: {} {what}", shown(form))));
                }
            }
        }
    }
    if place.block != Block::Panes && !seen.insert(place.block.clone()) {
        warnings.push(Problem(format!("{path}: \"{named}\" is placed already")));
        return Ok(None);
    }
    Ok(Some(place))
}

/// The keys of a block object in `tabs`, `stack` or the header besides its own: none it uses.
fn extra_keys(v: &Value, path: &str, read: &mut Read) {
    for key in v.as_object().into_iter().flat_map(|obj| obj.keys()) {
        if !matches!(key.as_str(), "block" | "form" | "open") {
            read.warnings.push(unknown(&format!("{path}.{key}")));
        }
    }
}

/// A node's own keys (`id`, `size`, `hidden`, `hideBelow`, `look`); `own` are its kind's.
fn props(
    node: &mut Node,
    obj: &Map<String, Value>,
    path: &str,
    read: &mut Read,
    own: &[&str],
) -> Result<(), Problem> {
    for (key, v) in obj {
        let at = format!("{path}.{key}");
        match key.as_str() {
            k if own.contains(&k) => {}
            "id" => {
                let Some(id) = v.as_str().filter(|id| valid_id(id)) else {
                    let what = "is not 1 to 40 letters, digits or -";
                    return Err(Problem(format!("{at}: {} {what}", shown(v))));
                };
                if SIDE_COLUMNS.contains(&id) && holds_panes(node) {
                    read.warn(format!(
                        "{at}: \"{id}\" is a side column, and the panes always show"
                    ));
                } else if read.ids.insert(id.to_owned()) {
                    node.id = Some(id.to_owned());
                } else {
                    read.warn(format!("{at}: \"{id}\" is used twice"));
                }
            }
            "size" => {
                let (min, max) = bounds(node);
                let size = number(v, &at)?;
                let fit = size.clamp(min, max);
                if fit != size {
                    let side = if size > max { "more" } else { "less" };
                    read.warn(format!("{at}: {} is {side} than {fit}, {fit} is used", shown(v)));
                }
                node.size = Some(fit);
            }
            "hideBelow" => node.hide_below = Some(number(v, &at)?),
            "look" => node.look = layout_look::read(v, &at, false, &mut read.warnings)?,
            "float" => node.floats = floats(v, &at, read)?,
            "hidden" => {
                let Some(hidden) = v.as_bool() else {
                    return Err(Problem(format!("{at}: {} is not true or false", shown(v))));
                };
                node.hidden = hidden;
            }
            _ => read.warnings.push(unknown(&at)),
        }
    }
    if holds_panes(node) {
        if node.hidden {
            node.hidden = false;
            read.warn(format!("{path}.hidden: the panes always show"));
        }
        if node.hide_below.take().is_some() {
            read.warn(format!("{path}.hideBelow: the panes always show"));
        }
    }
    Ok(())
}

/// A node's `float` list (#1023): blocks over its area, each at an edge and a third of it. A
/// block placed already, or one this version does not know, is dropped with a warning.
fn floats(v: &Value, path: &str, read: &mut Read) -> Result<Vec<Float>, Problem> {
    let Some(list) = v.as_array() else {
        return Err(Problem(format!("{path}: {} is not a list", shown(v))));
    };
    let mut out = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let at = format!("{path}[{i}]");
        read.count(&at)?;
        if !item.is_string() && item.get("block").is_none() {
            return Err(Problem(format!("{at}: {} is not a block", shown(item))));
        }
        let Some(place) = place(item, &at, &mut read.blocks, &mut read.warnings)? else {
            continue;
        };
        if matches!(place.block, Block::Panes | Block::Editor) {
            let id = place.block.id();
            return Err(Problem(format!("{at}: \"{id}\" cannot float")));
        }
        let mut float = Float {
            node: leaf(place),
            side: Side::Bottom,
            third: Third::End,
            width: floating::WIDTH,
            height: floating::HEIGHT,
            peek: None,
        };
        for (key, v) in item.as_object().into_iter().flatten() {
            let path = format!("{at}.{key}");
            let size = |v: &Value, read: &mut Read| -> Result<f32, Problem> {
                let n = number(v, &path)?;
                let fit = n.clamp(floating::MIN_SIZE, floating::MAX_SIZE);
                if fit != n {
                    read.warn(format!("{path}: {} is out of bounds, {fit} is used", shown(v)));
                }
                Ok(fit)
            };
            match key.as_str() {
                "block" | "form" | "open" => {}
                "edge" => {
                    float.side = v.as_str().and_then(Side::from_word).ok_or_else(|| {
                        Problem(format!("{path}: {} is not top, bottom, left or right", shown(v)))
                    })?;
                }
                "align" => {
                    float.third = v.as_str().and_then(Third::from_word).ok_or_else(|| {
                        Problem(format!("{path}: {} is not start, center or end", shown(v)))
                    })?;
                }
                "width" => float.width = size(v, read)?,
                "height" => float.height = size(v, read)?,
                "peek" => {
                    let n = number(v, &path)?;
                    let fit = n.clamp(1.0, floating::MAX_PEEK);
                    if fit != n {
                        read.warn(format!("{path}: {} is out of bounds, {fit} is used", shown(v)));
                    }
                    float.peek = Some(fit);
                }
                "id" => {
                    let Some(id) = v.as_str().filter(|id| valid_id(id)) else {
                        let what = "is not 1 to 40 letters, digits or -";
                        return Err(Problem(format!("{path}: {} {what}", shown(v))));
                    };
                    if read.ids.insert(id.to_owned()) {
                        float.node.id = Some(id.to_owned());
                    } else {
                        read.warn(format!("{path}: \"{id}\" is used twice"));
                    }
                }
                _ => read.warnings.push(unknown(&path)),
            }
        }
        float.node = keyed(float.node, &at);
        out.push(float);
    }
    Ok(out)
}

/// The file's `parts` (#1023): the mods in place of the notifications, the terminal's menu and
/// the link handlers. Each names a mod as a block does (`mod:<id>`).
fn parts(v: &Value, read: &mut Read) -> Result<Parts, Problem> {
    let Some(obj) = v.as_object() else {
        return Err(Problem(format!("parts: {} is not an object", shown(v))));
    };
    let one = |v: &Value, path: &str| -> Result<String, Problem> {
        match v.as_str().and_then(Block::from_id) {
            Some(Block::Mod(id)) => Ok(id),
            _ => Err(Problem(format!("{path}: {} is not a mod (\"mod:<id>\")", shown(v)))),
        }
    };
    let mut parts = Parts::default();
    for (key, v) in obj {
        let path = format!("parts.{key}");
        match key.as_str() {
            "notifications" => parts.notifications = Some(one(v, &path)?),
            "terminalMenu" => parts.terminal_menu = Some(one(v, &path)?),
            "activity" => parts.activity = Some(one(v, &path)?),
            "links" => {
                let Some(list) = v.as_array() else {
                    return Err(Problem(format!("{path}: {} is not a list", shown(v))));
                };
                for (i, item) in list.iter().enumerate() {
                    let id = one(item, &format!("{path}[{i}]"))?;
                    if parts.links.contains(&id) {
                        read.warn(format!("{path}[{i}]: \"mod:{id}\" is in the list already"));
                    } else {
                        parts.links.push(id);
                    }
                }
            }
            _ => read.warnings.push(unknown(&path)),
        }
    }
    Ok(parts)
}

fn valid_id(id: &str) -> bool {
    (1..=40).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn number(v: &Value, path: &str) -> Result<f32, Problem> {
    let n = v.as_f64().map(|n| n as f32).filter(|n| n.is_finite());
    n.ok_or_else(|| Problem(format!("{path}: {} is not a number", shown(v))))
}

/// Whether `node` is the panes or holds them.
pub fn holds_panes(node: &Node) -> bool {
    match &node.kind {
        Kind::Block(p) => p.block == Block::Panes,
        Kind::Row(c) | Kind::Column(c) => c.iter().any(holds_panes),
        Kind::Tabs(_) | Kind::Stack(_) => false,
    }
}

/// The header's items, read after `body`, which the toggles must name a node of, and where the
/// list has each.
fn header(
    v: &Value,
    body: &Node,
    read: &mut Read,
) -> Result<(Vec<HeaderItem>, Vec<usize>), Problem> {
    let Some(list) = v.as_array() else {
        return Err(Problem(format!("header: {} is not a list", shown(v))));
    };
    let mut seen = HashSet::new();
    // Each item draws an element of its own id: a second brand or toggle of one node would share
    // it. A second `space` is only room.
    let mut once = HashSet::new();
    let mut items = Vec::new();
    let mut at = Vec::new();
    for (i, item) in list.iter().enumerate() {
        // Every item read is pushed in this turn of the loop: its place is this one.
        at.truncate(items.len());
        at.resize(items.len() + 1, i);
        let path = format!("header[{i}]");
        read.count(&path)?;
        let named = item.as_str().map(str::to_owned).or_else(|| {
            let toggle = item.get("toggle")?.as_str()?;
            Some(format!("toggle:{toggle}"))
        });
        if let Some(named) = named.filter(|n| n != "space")
            && !once.insert(named)
        {
            read.warn(format!("{path}: {} is in the header already", shown(item)));
            continue;
        }
        let fixed = match item.as_str() {
            Some("brand") => Some(HeaderItem::Brand),
            Some("newTab") => Some(HeaderItem::NewTab),
            Some("update") => Some(HeaderItem::Update),
            Some("space") => Some(HeaderItem::Space),
            Some("layouts") => Some(HeaderItem::Layouts),
            _ => None,
        };
        if let Some(fixed) = fixed {
            items.push(fixed);
            continue;
        }
        if let Some(toggle) = item.get("toggle") {
            let Some(id) = toggle.as_str().filter(|id| valid_id(id)) else {
                let what = "is not a node's id";
                return Err(Problem(format!("{path}.toggle: {} {what}", shown(toggle))));
            };
            match find(body, id) {
                Some(node) if holds_panes(node) => {
                    read.warn(format!(
                        "{path}.toggle: \"{id}\" holds the panes, which always show"
                    ));
                }
                Some(_) => items.push(HeaderItem::Toggle(id.to_owned())),
                None => read.warn(format!("{path}.toggle: no node \"{id}\" in the body")),
            }
            continue;
        }
        if !item.is_string() && item.get("block").is_none() {
            return Err(Problem(format!("{path}: {} is not a header item", shown(item))));
        }
        let Some(place) = place(item, &path, &mut seen, &mut read.warnings)? else { continue };
        if matches!(place.block, Block::Panes | Block::Editor) {
            let id = place.block.id();
            return Err(Problem(format!("{path}: \"{id}\" cannot be in the header")));
        }
        extra_keys(item, &path, read);
        items.push(HeaderItem::Block(place));
    }
    at.truncate(items.len());
    Ok((items, at))
}

/// Bounds of `node`'s length in a row (its width) or a column (its height), in pixels: today's
/// sidebar bounds for a stack and the sidebar's blocks, the panel's for tabs and the other blocks,
/// the terminal's minimum for the panes, a row and a column, none of them over [`MAX_SIZE`].
pub fn bounds(node: &Node) -> (f32, f32) {
    use crate::sidebar::{
        MIN_TERMINAL_WIDTH, PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH,
    };
    let sidebar = (SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
    match &node.kind {
        Kind::Stack(_) => sidebar,
        Kind::Block(p) if matches!(p.block, Block::Tabs | Block::Workspaces | Block::Account) => {
            sidebar
        }
        Kind::Block(p) if !matches!(p.block, Block::Panes | Block::Editor) => {
            (PANEL_MIN_WIDTH, PANEL_MAX_WIDTH)
        }
        Kind::Tabs(_) => (PANEL_MIN_WIDTH, PANEL_MAX_WIDTH),
        Kind::Block(_) | Kind::Row(_) | Kind::Column(_) => (MIN_TERMINAL_WIDTH, MAX_SIZE),
    }
}

/// The header's height over the body, and the gap around the body's cards and between them.
pub const HEADER_HEIGHT: f32 = 40.0;
pub const GAP: f32 = 8.0;

/// Whether `node` draws anything in this version: a row or a column with a child that does, a
/// stack with `tabs`, `workspaces` or `account`, tabs with a block `panel` draws, a block that
/// is the panes or the editor, a sidebar block or one `panel` draws.
pub fn drawn(node: &Node, panel: &dyn Fn(&Block) -> bool) -> bool {
    let listed = |b: &Block| matches!(b, Block::Tabs | Block::Workspaces | Block::Account);
    match &node.kind {
        Kind::Row(children) | Kind::Column(children) => children.iter().any(|n| drawn(n, panel)),
        Kind::Stack(places) => places.iter().any(|p| listed(&p.block)),
        Kind::Tabs(places) => places.iter().any(|p| panel(&p.block)),
        Kind::Block(p) => {
            matches!(p.block, Block::Panes | Block::Editor) || listed(&p.block) || panel(&p.block)
        }
    }
}

impl HeaderItem {
    /// As Arrange names it on its head.
    pub fn name(&self) -> String {
        match self {
            HeaderItem::Brand => "Home".into(),
            HeaderItem::NewTab => "New tab".into(),
            HeaderItem::Update => "Update".into(),
            HeaderItem::Space => "Space".into(),
            HeaderItem::Layouts => "Layouts".into(),
            HeaderItem::Toggle(id) => format!("Toggle {id}"),
            HeaderItem::Block(place) => place.block.name(),
        }
    }

    /// As a layout file names it.
    pub fn id(&self) -> String {
        match self {
            HeaderItem::Brand => "brand".into(),
            HeaderItem::NewTab => "newTab".into(),
            HeaderItem::Update => "update".into(),
            HeaderItem::Space => "space".into(),
            HeaderItem::Layouts => "layouts".into(),
            HeaderItem::Toggle(id) => format!("toggle {id}"),
            HeaderItem::Block(place) => place.block.id(),
        }
    }
}

/// A body node's box in the window, for [`preview`].
#[derive(Clone, Debug, PartialEq)]
pub struct Boxed {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// What `layout` draws in a window `width` × `height` big, as a fresh start draws it, by the
/// window's own rules ([`fit_line`], [`drawn`], [`bounds`]): each body node that draws a block
/// with its box, then each node that does not show with why. `style` is the theme's in use, which
/// wins over the layout's looks as in the window (#1022).
pub fn boxes(
    layout: &Layout,
    width: f32,
    height: f32,
    panel: &dyn Fn(&Block) -> bool,
    style: &Style,
) -> (Vec<Boxed>, Vec<String>) {
    let mut out = (Vec::new(), Vec::new());
    // The room round the body's cards: the layout's gap (#1022), else today's.
    let gap = layout.look.gap.unwrap_or(GAP);
    let room = Boxed {
        name: String::new(),
        x: gap,
        y: HEADER_HEIGHT,
        w: (width - 2.0 * gap).max(0.0),
        h: (height - HEADER_HEIGHT - gap).max(0.0),
    };
    let root = Look { background: None, ..layout.look.clone() };
    place_node(&layout.body, room, (width, style), panel, &mut out, &root);
    out
}

/// `node`'s box and its children's in `room`; `above` is the look of the node above it, which
/// its own goes over (#1022): its gap spaces a line, its padding and border take room inside.
fn place_node(
    node: &Node,
    room: Boxed,
    (width, style): (f32, &Style),
    panel: &dyn Fn(&Block) -> bool,
    out: &mut (Vec<Boxed>, Vec<String>),
    above: &Look,
) {
    let look = layout_look::over(above, &node.look);
    let look = layout_look::with_theme(look, style, layout_look::THEME_IS_PICKED, false);
    let (children, row) = match &node.kind {
        Kind::Row(children) => (children, true),
        Kind::Column(children) => (children, false),
        _ => return out.0.push(Boxed { name: node_name(node), ..room }),
    };
    let own = layout_look::drawn(&look, &node.look, false);
    let inset = own.padding.unwrap_or(0.0) + own.border.map_or(0.0, |b| b.width);
    let room = Boxed {
        x: room.x + inset,
        y: room.y + inset,
        w: (room.w - 2.0 * inset).max(0.0),
        h: (room.h - 2.0 * inset).max(0.0),
        ..room
    };
    let gap = look.gap.unwrap_or(GAP);
    let not_shown = |n: &Node| {
        if n.hidden {
            Some("hidden".to_owned())
        } else if let Some(below) = n.hide_below.filter(|below| width < *below) {
            Some(format!("steps aside under {below} px"))
        } else {
            (!drawn(n, panel)).then(|| "nothing this version draws".to_owned())
        }
    };
    let why: Vec<Option<String>> = children.iter().map(not_shown).collect();
    let fit: Vec<Child> = children
        .iter()
        .zip(&why)
        .map(|(n, why)| Child { size: n.size, min: bounds(n).0, shown: why.is_none() })
        .collect();
    let lengths = fit_line(if row { room.w } else { room.h }, &fit, gap);
    let mut along = 0.0;
    for ((child, why), len) in children.iter().zip(why).zip(lengths) {
        if let Some(why) = why {
            out.1.push(format!("{}: {why}", node_name(child)));
            continue;
        }
        let inner = if row {
            Boxed { x: room.x + along, w: len, ..room.clone() }
        } else {
            Boxed { y: room.y + along, h: len, ..room.clone() }
        };
        place_node(child, inner, (width, style), panel, out, &look);
        along += len + gap;
    }
}

/// A node as an answer names it: its block, `tabs` or `stack` with their blocks; its id first.
fn node_name(node: &Node) -> String {
    let ids = |places: &[Place]| places.iter().map(|p| p.block.id()).collect::<Vec<_>>();
    let what = match &node.kind {
        Kind::Block(p) => p.block.id(),
        Kind::Tabs(places) => format!("tabs {}", ids(places).join(", ")),
        Kind::Stack(places) => format!("stack {}", ids(places).join(", ")),
        Kind::Row(_) => "row".into(),
        Kind::Column(_) => "column".into(),
    };
    match &node.id {
        Some(id) if *id != what => format!("{id} ({what})"),
        _ => what,
    }
}

/// `preview_layout`'s answer (#940) for the layout `id` in a window `width` × `height` big: the
/// header's items in their order, each body block's box with a letter, what does not show, and
/// a sketch of the window in those letters (`=` the header, `.` a gap).
pub fn preview(
    id: &str,
    layout: &Layout,
    width: f32,
    height: f32,
    panel: &dyn Fn(&Block) -> bool,
    style: &Style,
) -> String {
    let (placed, aside) = boxes(layout, width, height, panel, style);
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let letter = |i: usize| LETTERS.get(i).map_or('#', |&b| b as char);
    let header: Vec<String> = layout.header.iter().map(HeaderItem::id).collect();
    let mut text = format!(
        "Layout \"{id}\" ({}) in a window {width:.0} × {height:.0}:\nHeader: {}\nBody:\n",
        layout.name,
        header.join(", ")
    );
    for (i, b) in placed.iter().enumerate() {
        let (x, y, w, h) = (b.x, b.y, b.w, b.h);
        text.push_str(&format!("{} {}: x {x:.0}, y {y:.0}, {w:.0} × {h:.0}\n", letter(i), b.name));
    }
    if !aside.is_empty() {
        text.push_str("Not shown:\n");
        aside.iter().for_each(|line| text.push_str(&format!("- {line}\n")));
    }
    const COLS: usize = 64;
    let rows = ((height / width.max(1.0)) * COLS as f32 * 0.45).round().clamp(4.0, 32.0) as usize;
    text.push_str("Sketch:\n");
    for r in 0..rows {
        let py = (r as f32 + 0.5) * height / rows as f32;
        let line: String = (0..COLS)
            .map(|c| {
                let px = (c as f32 + 0.5) * width / COLS as f32;
                let inside =
                    |b: &Boxed| (b.x..b.x + b.w).contains(&px) && (b.y..b.y + b.h).contains(&py);
                match placed.iter().position(inside) {
                    _ if py < HEADER_HEIGHT => '=',
                    Some(i) => letter(i),
                    None => '.',
                }
            })
            .collect();
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// What each block is, for the guide: its id, and what it shows.
const BLOCK_GUIDE: [(&str, &str); 14] = [
    ("panes", "the active tab's panes. In the body only, exactly once."),
    (
        "tabs",
        "the open tabs with their panes, the documents and Put away, as the sidebar lists them.",
    ),
    ("workspaces", "the saved workspaces. Without it, their open tabs are listed under `tabs`."),
    ("account", "the account button. In a `stack` it stays at its foot."),
    ("memory", "Claude Code's memory notes."),
    ("files", "the files of the active tab's workspace or folder."),
    (
        "activity",
        "what the agents do. `form`: `board` shows the agents as cards in columns by state.",
    ),
    ("office", "the agent office."),
    ("sftp", "the SFTP browser."),
    ("forwards", "the port forwards with their switches."),
    ("smoke", "the smoke-test list."),
    ("prompts", "the prompt library."),
    (
        "editor",
        "the files opened from `files`, one tab each, while the panes stay on screen. In the body \
        only. Without it a file opens over the panes.",
    ),
    (
        "mod:<id>",
        "a mod's view, by the mod's id; empty while no such mod is installed. Alone, as a float or \
        in `frame.header`, not in `tabs` or `stack`. A mod placed here has no tab beside Activity; \
        one the layout does not place has.",
    ),
];

/// The layouts folder's `AGENTS.md`: what a layout is, every block, node kind, key and rule, the
/// default layout and an example. The app writes it again whenever it differs, so it always
/// matches this version's parser.
pub fn guide() -> String {
    guide_with(crate::flags::Flags::this_build().gallery)
}

/// [`guide`] with the part on sharing with the gallery only when `gallery` (#942's flag).
pub fn guide_with(gallery: bool) -> String {
    let blocks: String =
        BLOCK_GUIDE.iter().map(|(id, what)| format!("- `{id}`: {what}\n")).collect();
    let looks = layout_look::guide();
    format!(
        "# Manifold layouts\n\n\
        This folder holds the user's layouts for Manifold: how the main window is cut into \
        blocks, and where each block goes. Every `*.json` file in it is one layout; its id is \
        the file name without `.json` (`focus.json` is `focus`). Manifold writes this guide again \
        whenever it changes, so edits to it do not stay.\n\n\
        A layout places blocks and says how they look (`look`, `frame`): it changes no setting \
        and runs nothing but a pane header's mod. The \
        cards that ask the user something, dialogs, menus and toasts lie over every layout.\n\n\
        ## A layout file\n\n\
        One JSON object:\n\n\
        - `name`: what the menu and Settings show. Left out: the id.\n\
        - `header`: the title bar's items, left to right. Left out: the default layout's.\n\
        - `body`: the tree under the title bar. It holds `panes` exactly once.\n\
        - `look`: how the window looks; see below.\n\
        - `from`: the layout this one is a copy of. Duplicate writes it.\n\n\
        ## Manifold's own layouts\n\n\
        The files whose names start with `manifold-` are Manifold's own: read-only, and written \
        again at every start. To change one, duplicate it (Duplicate layout in Ctrl+K, or the \
        `duplicate` tool) and change the copy. A Manifold file someone edited anyway is kept as \
        `<id>-edited` at the next start.\n\n\
        Manifold writes into the file in use too: a divider the user drags sets a node's \
        `size`, a toggle its `hidden`, and Arrange (in the layouts menu) moves the blocks the \
        user drags: beside another in a new row or column, into its tabs, into the header, or \
        out. It changes the file as it is at that moment, keeps every key and its order, and \
        writes it back with two spaces. So read a file again before you change it.\n\n\
        ## The body\n\n\
        A node is one of:\n\n\
        - a block's id as a text, `\"files\"`, or an object with `block`: \
        `{{\"block\": \"activity\", \"form\": \"board\"}}`;\n\
        - `row`, as `{{\"row\": [...]}}`: its nodes side by side, each a card of its own;\n\
        - `column`, as `{{\"column\": [...]}}`: the same, stacked;\n\
        - `tabs`, as `{{\"tabs\": [...]}}`: blocks at one place, one shown, a tab bar on top. \
        Blocks only;\n\
        - `stack`, as `{{\"stack\": [...]}}`: blocks in one card, one under the other, scrolling \
        together. \
        Blocks only.\n\n\
        Every node may also have:\n\n\
        - `id`: its name, 1 to 40 letters, digits or `-`, for a `toggle` and the keys. The \
        sidebar's key (Ctrl+B) shows and hides the node `left`, the side panel's (Ctrl+J) the \
        node `right`.\n\
        - `size`: its width in a row, its height in a column, in pixels. Left out: it grows, and \
        the nodes that grow share the rest evenly. A size outside a block's bounds is read as the \
        nearest bound.\n\
        - `hidden`: `true` while it is toggled off.\n\
        - `hideBelow`: a window width in pixels under which it steps aside; it comes back when the \
        window grows.\n\
        - `look`: how it looks; see below.\n\
        - `float`: blocks that float over it; see below.\n\n\
        The node that holds `panes` never hides and never steps aside.\n\n\
        ## The blocks\n\n{blocks}\n\
        This version draws only `tabs`, `workspaces` and `account` in a `stack`.\n\n\
        ## The header\n\n\
        - `brand`: Manifold's name, which opens Home.\n\
        - `newTab`: the + of a new tab.\n\
        - `update`: the update's pill, and the screenshot mode chip.\n\
        - `space`: the free stretch that moves the window. A header without one gets one at its \
        end.\n\
        - `layouts`: the menu of layouts.\n\
        - `{{\"toggle\": \"<id>\"}}`: a button that shows and hides the body's node of that id.\n\
        - a block's id, or an object with `block` and `open`: the block's button. `open` is \
        `place` (show it where the body places it), `drop` (drop it down over the panes) or \
        `window` (its own window: `office` and `sftp` only).\n\n\
        Each item is in the header once; `space` may repeat.\n\n\
        ## Floating blocks\n\n\
        Any node may have `float`: a list of blocks that float over its area, each a block's id \
        or an object with `block` and these keys:\n\n\
        - `edge`: `top`, `bottom`, `left` or `right`. Left out: `bottom`.\n\
        - `align`: `start`, `center` or `end`, the third of that edge. Left out: `end`.\n\
        - `width`, `height`: its size in pixels, {min} to {max}. Left out: {w} × {h}.\n\
        - `peek`: a drawer. Only this many pixels (1 to {peek}) show at its edge until the \
        pointer is on it; then it slides out, and back a moment after the pointer leaves. Its \
        block's button and Ctrl+K slide it out too.\n\
        - `id`: as a node's.\n\n\
        A float takes its own clicks and lies over what its node draws. The user can drag it by \
        the grip along its top anywhere; let go, it springs to the nearest edge and third, and Manifold writes that \
        `edge` and `align` into the file. `panes` and `editor` cannot float.\n\n\
        ```json\n\
        {{\"name\": \"Clock corner\",\n \
          \"body\": {{\"row\": [\"panes\"],\n \
            \"float\": [{{\"block\": \"mod:clock\", \"edge\": \"top\", \"align\": \"end\", \
        \"width\": 180, \"height\": 60}},\n \
                      {{\"block\": \"files\", \"edge\": \"left\", \"peek\": 6}}]}}}}\n\
        ```\n\n\
        ## Parts\n\n\
        `parts` puts a mod in place of a part of Manifold, each named as a block is \
        (`\"mod:<id>\"`):\n\n\
        - `notifications`: every notification shows through this mod instead of Manifold's \
        cards. The mod reads them from `manifold.props().notifications`.\n\
        - `terminalMenu`: a right-click in a terminal opens this mod at the pointer instead of \
        pasting. It reads the terminal from `manifold.props().terminal` and acts on it with \
        `manifold.terminal`.\n\
        - `links`: a list of mods asked in order about a link clicked in a terminal. Each \
        answers handled or passes (`manifold.on(\"link\", …)`); when all pass, the link opens \
        as usual.\n\
        - `activity`: the side panel's Activity shows this mod instead of Manifold's list. The \
        mod reads the agents and the log from `manifold.activity()`.\n\n\
        `notifications` and `activity` take only the user's own mods and Manifold's. One from the \
        gallery, a link or another device gets nothing there, and Manifold's own show.\n\n\
        The mods' own guide (`mods/AGENTS.md`) says how a mod does each.\n\n\
        ## What refuses a file, and what only warns\n\n\
        A refused file does not apply, and its last good version stays: not JSON, larger than \
        256 KB, no `panes` in the body or `panes` twice, `panes` in the header, in `tabs` or in \
        `stack`, nested deeper than {MAX_DEPTH}, more than {MAX_NODES} nodes and header items, or \
        a value of the wrong kind (`name` not a text, `size` or `hideBelow` not a number, `hidden` \
        not true or false, an `id` that is not 1 to 40 letters, digits or `-`, `open` not one of \
        its three).\n\n\
        Listed as a problem, but the rest applies: a key Manifold does not know, a block it does \
        not know (its place stays empty), a block placed twice (it keeps its first place), an item \
        twice in the header, a `size` outside its bounds, `hidden` or `hideBelow` on the node of \
        the panes, a `form` or `open` a block does not have, a toggle of a node the body does not \
        have.\n\n\
        {looks}\n\
        ## Checking your work\n\n\
        After a save, wait about two seconds, then read `PROBLEMS.txt` in this folder. Its first \
        line is the time Manifold last read the folder, then one line per file: `ok`, or what is \
        wrong and where (`focus.json: body.row[1]: \"panes\" appears twice`).\n\n\
        The `preview_layout` tool, with the file's id, answers the same problems and then what \
        the user's window would show: each block's box, what steps aside, the header's items and \
        a small sketch. Give it a `width` and `height` to see a smaller or larger window. Write, \
        preview, read its answer, and write again until it is what the user asked for.\n\n\
        ## Using a layout\n\n\
        The `set_layout` tool switches to it (Manifold asks the user on a card first); with \
        `\"workspace\": true` it becomes the layout of this tab's saved workspace. Or ask the user \
        to pick it in the title bar's Layouts menu or in Settings, Appearance, Layout. A change \
        to the file in use shows within two seconds.\n\n\
        ## The way back\n\n\
        Ctrl+Shift+R (Shift+Cmd+R on macOS) always shows the default layout and the Graphite \
        theme, whatever was in use.\n\n\
        ## The default layout\n\n\
        ```json\n{DEFAULT_JSON}\n```\n\n\
        ## Example: Activity under the panes, Files and Memory at the right, no sidebar\n\n\
        ```json\n{EXAMPLE_JSON}\n```\n\n\
        ## Example: an IDE, the files at the left, the open files in the middle, the terminals \
        under them\n\n\
        A file opened from Files gets a tab in `editor`; the panes stay under it.\n\n\
        ```json\n{IDE_JSON}\n```\n\n\
        {sharing}",
        min = floating::MIN_SIZE,
        max = floating::MAX_SIZE,
        w = floating::WIDTH,
        h = floating::HEIGHT,
        peek = floating::MAX_PEEK,
        sharing = crate::gallery::sharing_part("layout", gallery),
    )
}

/// The guide's example of an IDE (#996).
pub const IDE_JSON: &str = r#"{
  "name": "IDE",
  "header": ["brand", "newTab", "update", "space", "layouts", {"toggle": "left"}, {"toggle": "right"}],
  "body": {"row": [
    {"id": "left", "tabs": ["files", "memory"], "size": 280},
    {"column": ["editor", {"block": "panes", "size": 260}]},
    {"id": "right", "stack": ["tabs", "workspaces", "account"], "size": 220, "hideBelow": 1100}
  ]}
}"#;

/// A mod's card when the layout in use shows no mod (#993): they need Activity in a tab bar.
pub const NO_MOD_PLACE: &str = "Not shown: no tab bar holds Activity";

/// The same for a mod the layout places itself ([`Layout::shows_mod`], #1198).
pub const PLACED_MOD: &str = "Shown where your layout puts it";

/// The guide's example.
pub const EXAMPLE_JSON: &str = r#"{
  "name": "Focus",
  "header": ["brand", "newTab", "update", "space", "activity", "layouts", {"toggle": "right"}],
  "body": {"row": [
    {"column": ["panes", {"block": "activity", "size": 240}]},
    {"id": "right", "tabs": ["files", "memory"], "size": 360, "hideBelow": 900}
  ]}
}"#;

/// A child of a row or a column, for [`fit_line`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Child {
    /// Its stored length; `None` grows.
    pub size: Option<f32>,
    /// What it keeps before the next one gives.
    pub min: f32,
    pub shown: bool,
}

/// The lengths to draw `children` at in a line `length` long, a `divider` between each two shown
/// ones: a fixed child at its size, the growing ones sharing the rest evenly, a hidden one at 0.
/// The stored sizes stay as they are, so a window small for a while gets them back. When the line
/// is short, room is taken in this order: the fixed children from the last to the first down to
/// their minimum, then the growing children's minimums, then the fixed children from the last to
/// the first down to 0 (Electron's `side-column-fit.ts`, for any number of children). Never below
/// 0; a line of no finite length draws nothing.
pub fn fit_line(length: f32, children: &[Child], divider: f32) -> Vec<f32> {
    let mut out = vec![0.0; children.len()];
    if !length.is_finite() {
        return out;
    }
    let shown: Vec<usize> = (0..children.len()).filter(|&i| children[i].shown).collect();
    let fixed: Vec<usize> = shown.iter().copied().filter(|&i| children[i].size.is_some()).collect();
    let growing = shown.len() - fixed.len();
    let finite = |n: f32| if n.is_finite() { n.max(0.0) } else { 0.0 };
    for &i in &fixed {
        out[i] = finite(children[i].size.unwrap_or(0.0));
    }
    let dividers = shown.len().saturating_sub(1) as f32 * divider;
    let grow_min: f32 = shown
        .iter()
        .filter(|&&i| children[i].size.is_none())
        .map(|&i| finite(children[i].min))
        .sum();
    let mut over = fixed.iter().map(|&i| out[i]).sum::<f32>() + dividers + grow_min - length;
    let mut take = |have: f32, floor: f32| {
        let cut = over.min(have - floor).max(0.0);
        over -= cut;
        have - cut
    };
    for &i in fixed.iter().rev() {
        out[i] = take(out[i], finite(children[i].min));
    }
    take(grow_min, 0.0);
    for &i in fixed.iter().rev() {
        out[i] = take(out[i], 0.0);
    }
    if growing > 0 {
        let rest = length - fixed.iter().map(|&i| out[i]).sum::<f32>() - dividers;
        let each = rest.max(0.0) / growing as f32;
        for &i in shown.iter().filter(|&&i| children[i].size.is_none()) {
            out[i] = each;
        }
    }
    out
}

/// What a drag of the divider between two shown children of a line resizes (#940): one child,
/// by its index, from the length it is drawn at, within its bounds and what the line has room for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Divider {
    pub child: usize,
    /// 1.0: it gets longer as the pointer moves on along the line; -1.0: shorter.
    sign: f32,
    start: f32,
    min: f32,
    max: f32,
}

impl Divider {
    /// The divider between the shown children `before` and `after` of a line `length` long. It
    /// resizes the fixed child beside it that keeps the divider under the pointer: the one before
    /// it while a child from `after` on grows (and takes what it gives) or none grows at all,
    /// else the one after it. Between two growing children it gives the one after it a size, or
    /// the one before it when the one after it is `panes`: the child that holds the panes always
    /// grows. `max_of`: a child's largest length.
    pub fn between(
        length: f32,
        children: &[Child],
        gap: f32,
        (before, after): (usize, usize),
        panes: Option<usize>,
        max_of: &dyn Fn(usize) -> f32,
    ) -> Option<Divider> {
        let grows = |i: usize| children.get(i).is_some_and(|c| c.shown && c.size.is_none());
        let fixed = |i: usize| children.get(i).is_some_and(|c| c.shown && c.size.is_some());
        let grows_before = (0..=before).any(grows);
        let grows_after = (after..children.len()).any(grows);
        let (child, sign) = if fixed(before) && (grows_after || !grows_before) {
            (before, 1.0)
        } else if fixed(after) || (grows(after) && panes != Some(after)) {
            (after, -1.0)
        } else if grows(before) && panes != Some(before) {
            (before, 1.0)
        } else {
            return None;
        };
        let lengths = fit_line(length, children, gap);
        let shown = children.iter().filter(|c| c.shown).count();
        let free = length - lengths.iter().sum::<f32>() - shown.saturating_sub(1) as f32 * gap;
        // What the growing children can give before they are at their least.
        let give: f32 = (0..children.len())
            .filter(|&i| i != child && grows(i))
            .map(|i| (lengths[i] - children[i].min).max(0.0))
            .sum();
        let start = lengths[child];
        let max = max_of(child).min(start + free.max(0.0) + give);
        Some(Divider { child, sign, start, min: children[child].min, max })
    }

    /// The child's length, in whole pixels, with the pointer `moved` along the line since the
    /// drag began.
    pub fn size_at(&self, moved: f32) -> f32 {
        (self.start + self.sign * moved).min(self.max).max(self.min).round()
    }
}

/// Whether a pane's leaf shows a block instead of a terminal (#940): it carries `block`, known to
/// this version or not, so it never gets a shell.
pub fn is_block_leaf(leaf: &Value) -> bool {
    leaf.get("block").is_some_and(|b| !b.is_null())
}

/// The block a pane's leaf shows (`{"block": "office"}`, `"form": "board"` for Activity); `None`
/// for a terminal's leaf, a block this version does not know and one no pane can show.
pub fn pane_block(leaf: &Value) -> Option<Place> {
    let block = Block::from_id(leaf.get("block")?.as_str()?).filter(Block::can_be_pane)?;
    let board = leaf.get("form").and_then(Value::as_str) == Some("board");
    let form = (board && block == Block::Activity).then_some(Form::Board);
    Some(Place { block, form, open: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_with_a_block_shows_it_and_gets_no_shell() {
        use serde_json::json;
        let office = json!({"type": "leaf", "id": "pane-7", "block": "office"});
        assert!(is_block_leaf(&office) && crate::agent_pane::needs_no_shell(&office));
        assert_eq!(pane_block(&office), Some(Place::of(Block::Office)));
        let board = json!({"type": "leaf", "block": "activity", "form": "board"});
        assert_eq!(pane_block(&board).and_then(|p| p.form), Some(Form::Board));
        // A form only Activity has; a block no pane shows; one this version does not know.
        assert_eq!(pane_block(&json!({"block": "files", "form": "board"})).unwrap().form, None);
        for id in ["panes", "tabs", "account", "nope"] {
            let leaf = json!({"type": "leaf", "block": id});
            assert_eq!(pane_block(&leaf), None, "{id}");
            assert!(crate::agent_pane::needs_no_shell(&leaf), "{id} gets a shell");
        }
        assert!(!is_block_leaf(&json!({"type": "leaf", "block": null})));
        let fields = Place { block: Block::Activity, form: Some(Form::Board), open: None };
        let leaf = Value::Object(fields.leaf_fields());
        assert_eq!(pane_block(&leaf), Some(fields));
    }

    #[test]
    fn a_block_a_pane_shows_takes_no_room_in_its_place() {
        let text = r#"{"body":{"row":[{"id":"left","stack":["tabs","workspaces"]},"panes",
            {"tabs":["memory","files"]},"office"]}}"#;
        let layout = parse("x", text).layout.unwrap();
        let out = layout.without(&[Block::Files, Block::Office, Block::Workspaces]);
        let kids = row(&out);
        assert_eq!(kids.len(), 3, "the office's node goes");
        assert_eq!(kids[0].kind, Kind::Stack(vec![Place::of(Block::Tabs)]));
        assert_eq!(kids[0].key, row(&layout)[0].key, "a node keeps its key");
        assert_eq!(kids[2].kind, Kind::Tabs(vec![Place::of(Block::Memory)]));
        // A tabs node whose blocks all show in panes takes no room at all.
        let out = layout.without(&[Block::Memory, Block::Files]);
        assert!(!out.places(&Block::Memory) && row(&out).len() == 3);
        assert_eq!(layout.without(&[]), layout);
    }

    fn err(text: &str) -> String {
        parse("x", text).layout.unwrap_err().0
    }

    /// #940: a divider resizes the fixed child beside it that keeps the divider under the
    /// pointer, within the child's bounds and the room the line has.
    #[test]
    fn a_divider_resizes_the_fixed_child_beside_it() {
        let fixed = |size: f32| Child { size: Some(size), min: 160.0, shown: true };
        let grow = Child { size: None, min: 240.0, shown: true };
        let max = |_: usize| 640.0_f32;
        let between =
            |children: &[Child], pair| Divider::between(1000.0, children, 8.0, pair, None, &max);
        // sidebar | panes | panel: each side column by the divider beside it.
        let row = [fixed(220.0), grow, fixed(300.0)];
        let left = between(&row, (0, 1)).unwrap();
        assert_eq!((left.child, left.size_at(30.0), left.size_at(-30.0)), (0, 250.0, 190.0));
        let right = between(&row, (1, 2)).unwrap();
        assert_eq!((right.child, right.size_at(-30.0), right.size_at(30.0)), (2, 330.0, 270.0));
        // Within its bounds, and no wider than the panes can give: 1000 - 300 - 16 - 240 = 444.
        assert_eq!((left.size_at(-500.0), left.size_at(500.0)), (160.0, 444.0));
        // Two fixed ones right of the panes: the one after the divider, so the divider follows.
        let row = [grow, fixed(200.0), fixed(300.0)];
        assert_eq!(between(&row, (1, 2)).unwrap().child, 2);
        assert_eq!(between(&row, (0, 1)).unwrap().child, 1);
        // Two left of them, and two with nothing that grows: the one before it.
        let row = [fixed(200.0), fixed(300.0), grow];
        assert_eq!(between(&row, (0, 1)).unwrap().child, 0);
        assert_eq!(between(&row[..2], (0, 1)).unwrap().size_at(40.0), 240.0);
        // A hidden child between the two is not the divider's.
        let hidden = Child { size: Some(100.0), min: 0.0, shown: false };
        let row = [fixed(220.0), hidden, grow];
        assert_eq!(between(&row, (0, 2)).unwrap().size_at(10.0), 230.0);
        // Two growing ones: the one after it gets a size, from the length it is drawn at; never
        // the one that holds the panes.
        let row = [grow, grow];
        let second = between(&row, (0, 1)).unwrap();
        assert_eq!((second.child, second.size_at(-50.0)), (1, 546.0));
        let panes_last = Divider::between(1000.0, &row, 8.0, (0, 1), Some(1), &max).unwrap();
        assert_eq!((panes_last.child, panes_last.size_at(50.0)), (0, 546.0));
        assert_eq!(Divider::between(1000.0, &[grow], 8.0, (0, 1), Some(0), &max), None);
    }

    fn row(layout: &Layout) -> &[Node] {
        match &layout.body.kind {
            Kind::Row(children) => children,
            other => panic!("not a row: {other:?}"),
        }
    }

    #[test]
    fn a_small_layout_parses() {
        let text = r#"{"name":"Focus","body":{"row":["panes",{"tabs":["files"],"size":300}]}}"#;
        let p = parse("focus", text);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        assert_eq!(layout.name, "Focus");
        let children = row(&layout);
        assert_eq!(children[0].kind, Kind::Block(Place::of(Block::Panes)));
        assert_eq!(children[1].kind, Kind::Tabs(vec![Place::of(Block::Files)]));
        assert_eq!(children[1].size, Some(300.0));
        // No header: the default's, without the toggles of nodes this body does not have.
        let mut header = default_layout().header;
        header.retain(|item| !matches!(item, HeaderItem::Toggle(_)));
        assert_eq!(layout.header, header);
        // No name: the id.
        assert_eq!(parse("focus", r#"{"body":"panes"}"#).layout.unwrap().name, "focus");
    }

    /// #940: Arrange finds a header item in the file by where the list has it, also past an
    /// item the parser dropped.
    #[test]
    fn the_header_says_where_the_file_has_each_item() {
        let text = r#"{"header":["brand","future","space","brand",{"toggle":"nope"},"layouts"],
            "body":"panes"}"#;
        let layout = parse("x", text).layout.unwrap();
        assert_eq!(layout.header, [HeaderItem::Brand, HeaderItem::Space, HeaderItem::Layouts]);
        assert_eq!(layout.header_at, [0, 2, 5]);
        // The default's header is no list of the file's.
        assert!(parse("x", r#"{"body":"panes"}"#).layout.unwrap().header_at.is_empty());
    }

    #[test]
    fn panes_are_there_exactly_once() {
        assert_eq!(err(r#"{"body":{"row":["files"]}}"#), "body: no \"panes\" in the body");
        assert_eq!(
            err(r#"{"body":{"row":["panes","panes"]}}"#),
            "body.row[1]: \"panes\" appears twice"
        );
        assert_eq!(
            err(r#"{"header":["panes"],"body":"panes"}"#),
            "header[0]: \"panes\" cannot be in the header"
        );
        assert_eq!(err("{}"), "no \"body\"");
    }

    /// Review focus: no layout can hide the panes.
    #[test]
    fn panes_never_hide() {
        assert_eq!(
            err(r#"{"body":{"tabs":["panes","files"]}}"#),
            "body.tabs[0]: \"panes\" cannot be in tabs"
        );
        let stack = err(r#"{"body":{"stack":["panes"]}}"#);
        assert_eq!(stack, "body.stack[0]: \"panes\" cannot be in stack");
        let text = r#"{"body":{"row":[{"column":["panes"],"hidden":true,"hideBelow":900}]}}"#;
        let p = parse("x", text);
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        let column = &row(&layout)[0];
        assert!(!column.hidden && column.hide_below.is_none());
        // The app hides `left` and `right` with their columns: the panes' node is neither.
        let p = parse("x", r#"{"body":{"row":[{"id":"left","column":["panes"]},"files"]}}"#);
        assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
        assert!(p.layout.unwrap().node("left").is_none());
        let text =
            r#"{"header":[{"toggle":"main"}],"body":{"row":[{"id":"main","column":["panes"]}]}}"#;
        let p = parse("x", text);
        assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
        assert!(p.layout.unwrap().header.is_empty(), "a toggle hides the panes");
    }

    /// Review focus: a file from a newer version loads.
    #[test]
    fn newer_files_still_load() {
        let text = r#"{"glow":1,"header":["brand","clock"],"body":{"row":["panes","weather",
            {"block":"activity","form":"spiral"}],"gap":4}}"#;
        let p = parse("x", text);
        // glow, clock, weather, spiral, gap
        assert_eq!(p.warnings.len(), 5, "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        assert_eq!(layout.header, [HeaderItem::Brand]);
        assert_eq!(row(&layout).len(), 2);
    }

    /// Review focus: a block placed twice keeps its first place.
    #[test]
    fn a_block_twice_keeps_its_first_place() {
        let p = parse("x", r#"{"body":{"row":["files","panes",{"tabs":["files"]}]}}"#);
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        assert_eq!(row(&layout).len(), 2, "the emptied tabs node is dropped");
        // The header has places of its own.
        let p = parse("x", r#"{"header":["files","files"],"body":{"row":["panes","files"]}}"#);
        assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
    }

    #[test]
    fn limits_refuse() {
        let deep = format!("{}\"panes\"{}", "{\"row\":[".repeat(9), "]}".repeat(9));
        assert!(err(&format!("{{\"body\":{deep}}}")).contains("deeper"));
        let many = vec!["\"files\""; 70].join(",");
        assert!(err(&format!("{{\"body\":{{\"row\":[\"panes\",{many}]}}}}")).contains("nodes"));
        assert!(err(&" ".repeat(262_145)).contains("larger"));
        assert!(err("{").starts_with("not JSON at line 1"));
        assert_eq!(err("[]"), "a layout file is one JSON object");
    }

    #[test]
    fn values_are_checked() {
        let size = err(r#"{"body":{"row":["panes",{"tabs":["files"],"size":"wide"}]}}"#);
        assert_eq!(size, "body.row[1].size: \"wide\" is not a number");
        let id = err(r#"{"body":{"row":["panes",{"tabs":["files"],"id":"a b"}]}}"#);
        assert!(id.starts_with("body.row[1].id:"), "{id}");
        let open = err(r#"{"body":{"row":["panes",{"block":"files","open":"fly"}]}}"#);
        assert!(open.starts_with("body.row[1].open:"), "{open}");
        assert!(err(r#"{"name":4,"body":"panes"}"#).starts_with("name:"));
        let hidden = err(r#"{"body":{"row":["panes",{"tabs":["files"],"hidden":1}]}}"#);
        assert!(hidden.starts_with("body.row[1].hidden:"), "{hidden}");
        let toggle = err(r#"{"header":[{"toggle":7}],"body":"panes"}"#);
        assert!(toggle.starts_with("header[0].toggle:"), "{toggle}");
        let two = err(r#"{"body":{"row":["panes"],"tabs":["files"]}}"#);
        assert!(two.starts_with("body:"), "{two}");
        let tabs = err(r#"{"body":{"row":["panes",{"tabs":[{"row":["files"]}]}]}}"#);
        assert!(tabs.starts_with("body.row[1].tabs[0]:"), "{tabs}");
    }

    #[test]
    fn a_header_item_counts_as_having_the_block() {
        let text = r#"{"header":["brand","workspaces"],"body":{"row":["panes","files"]}}"#;
        let layout = parse("x", text).layout.unwrap();
        assert!(layout.has(&Block::Workspaces) && !layout.places(&Block::Workspaces));
        assert!(layout.has(&Block::Files) && layout.places(&Block::Files));
        assert!(!layout.has(&Block::Memory));
        let text =
            r#"{"body":{"row":["panes",{"tabs":["files",{"block":"activity","form":"board"}]}]}}"#;
        let layout = parse("x", text).layout.unwrap();
        assert_eq!(layout.place(&Block::Activity).and_then(|p| p.form), Some(Form::Board));
        assert_eq!(layout.place(&Block::Files).map(|p| p.form), Some(None));
    }

    #[test]
    fn each_block_opens_as_the_spec_says() {
        let drop = [Block::Activity, Block::Forwards, Block::Smoke, Block::Account];
        for (id, block) in &BUILT_IN {
            let want = if drop.contains(block) { Open::Drop } else { Open::Place };
            assert_eq!(block.default_open(), want, "{id}");
        }
        let mut files = Place::of(Block::Files);
        assert_eq!(files.open_now(), Open::Place);
        files.open = Some(Open::Drop);
        assert_eq!(files.open_now(), Open::Drop);
    }

    #[test]
    fn forms_opens_and_toggles() {
        let text = r#"{"header":[{"toggle":"side"},{"toggle":"gone"},
            {"block":"office","open":"window"},{"block":"files","open":"window"}],
            "body":{"row":["panes",{"id":"side","column":[{"block":"activity","form":"board"},
            {"block":"memory","form":"board"}]}]}}"#;
        let p = parse("x", text);
        // the toggle naming no node, files' window, memory's form
        assert_eq!(p.warnings.len(), 3, "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        let office = Place { block: Block::Office, form: None, open: Some(Open::Window) };
        assert_eq!(
            layout.header,
            [
                HeaderItem::Toggle("side".into()),
                HeaderItem::Block(office),
                HeaderItem::Block(Place::of(Block::Files)),
            ]
        );
        let Kind::Column(side) = &layout.node("side").unwrap().kind else { panic!() };
        let board = Place { block: Block::Activity, form: Some(Form::Board), open: None };
        assert_eq!(side[0].kind, Kind::Block(board));
        assert_eq!(side[1].kind, Kind::Block(Place::of(Block::Memory)));
    }

    /// #1022: the file's own `look`, a node's and the panes' `frame` read; a frame elsewhere
    /// and `windowBlur` below the root warn.
    #[test]
    fn looks_and_the_panes_frame_read() {
        let text = r##"{"look": {"radius": 12, "windowBlur": true},
            "body": {"row": [
                {"id": "left", "stack": ["tabs"], "look": {"background": "#101010",
                    "windowBlur": true}},
                {"block": "panes", "frame": {"gap": 4, "header": {"mod": "bar"}}},
                {"block": "files", "frame": {"gap": 2}}
            ]}}"##;
        let p = parse("x", text);
        let layout = p.layout.unwrap();
        assert_eq!(layout.look.radius, Some(12.0));
        assert!(layout.look.window_blur);
        assert_eq!(layout.frame.gap, Some(4.0));
        assert_eq!(layout.frame.header.as_ref().map(|h| h.id.as_str()), Some("bar"));
        let left = layout.node("left").unwrap();
        assert!(left.look.background.is_some() && !left.look.window_blur);
        let lines: Vec<String> = p.warnings.into_iter().map(|w| w.0).collect();
        assert_eq!(
            lines,
            [
                "body.row[0].look.windowBlur: only the file's own look",
                "body.row[2].frame: only the panes' block has a frame",
            ]
        );
        assert_eq!(
            err(r#"{"look": {"gap": -1}, "body": "panes"}"#),
            "look.gap: not a number from 0 to 48"
        );
        assert_eq!(parse("x", r#"{"body": "panes"}"#).layout.unwrap().frame, Frame::default());
    }

    /// #1023: a node's `float` list and the file's `parts` read; what would hide the panes or
    /// a part that names no mod refuses, what this version does not know warns.
    #[test]
    fn floats_and_parts_read() {
        let text = r#"{"body": {"row": ["panes", {"id": "right", "tabs": ["memory"]}],
                "float": ["mod:clock",
                    {"block": "files", "edge": "left", "align": "center", "peek": 99,
                     "width": 10, "colour": "red"},
                    "memory"]},
            "parts": {"notifications": "mod:toasts", "terminalMenu": "mod:menu",
                "links": ["mod:jira", "mod:gh", "mod:jira"], "tabs": "mod:x",
                "activity": "mod:feed"}}"#;
        let p = parse("x", text);
        let layout = p.layout.unwrap();
        let floats = &layout.body.floats;
        assert_eq!(floats.len(), 2, "memory is placed already");
        assert_eq!(floats[0].place().block, Block::Mod("clock".into()));
        assert_eq!((floats[0].side, floats[0].third), (Side::Bottom, Third::End));
        assert_eq!((floats[1].side, floats[1].third), (Side::Left, Third::Center));
        assert_eq!(
            (floats[1].peek, floats[1].width),
            (Some(floating::MAX_PEEK), floating::MIN_SIZE)
        );
        assert_eq!(floats[1].node.key, "body.float[1]");
        assert!(layout.places(&Block::Files));
        let way: Vec<&str> = layout.way_to(&Block::Files).iter().map(|n| n.key.as_str()).collect();
        assert_eq!(way, ["body", "body.float[1]"]);
        assert_eq!(layout.parts.notifications.as_deref(), Some("toasts"));
        assert_eq!(layout.parts.terminal_menu.as_deref(), Some("menu"));
        assert_eq!(layout.parts.links, ["jira", "gh"]);
        assert_eq!(layout.parts.activity.as_deref(), Some("feed"));
        let lines: Vec<String> = p.warnings.into_iter().map(|w| w.0).collect();
        assert_eq!(lines.len(), 6, "{lines:?}");
        // Taken out with the block a pane shows, as a node is.
        assert!(layout.without(&[Block::Files]).body.floats.len() == 1);
        assert_eq!(
            err(r#"{"body": {"row": ["panes"], "float": ["editor"]}}"#),
            "body.float[0]: \"editor\" cannot float"
        );
        assert_eq!(
            err(r#"{"body": {"row": ["panes"], "float": [{"block": "files", "edge": "up"}]}}"#),
            "body.float[0].edge: \"up\" is not top, bottom, left or right"
        );
        assert_eq!(
            err(r#"{"body": "panes", "parts": {"links": ["files"]}}"#),
            "parts.links[0]: \"files\" is not a mod (\"mod:<id>\")"
        );
    }

    /// #1057: a layout names a mod in the body, a float, the panes' header or a part's place; a
    /// mod it names nowhere is not named.
    #[test]
    fn a_layout_names_a_mod_wherever_it_shows_one() {
        let named = |text: &str, id: &str| parse("x", text).layout.unwrap().names_mod(id);
        assert!(named(r#"{"body": {"row": ["panes", "mod:a"]}}"#, "a"));
        assert!(named(r#"{"body": {"row": ["panes"], "float": ["mod:a"]}}"#, "a"));
        let header =
            r#"{"body": {"row": [{"block": "panes", "frame": {"header": {"mod": "a"}}}]}}"#;
        assert!(named(header, "a"));
        assert!(named(r#"{"body": "panes", "parts": {"notifications": "mod:a"}}"#, "a"));
        assert!(named(r#"{"body": "panes", "parts": {"terminalMenu": "mod:a"}}"#, "a"));
        assert!(named(r#"{"body": "panes", "parts": {"activity": "mod:a"}}"#, "a"));
        assert!(named(r#"{"body": "panes", "parts": {"links": ["mod:b", "mod:a"]}}"#, "a"));
        let everywhere = r#"{"body": {"row": [{"block": "panes", "frame": {"header": {"mod": "b"}}},
                "mod:b"], "float": ["mod:b"]},
            "parts": {"notifications": "mod:b", "activity": "mod:b", "terminalMenu": "mod:b",
                "links": ["mod:b"]}}"#;
        assert!(!named(everywhere, "a"));
        assert!(!named(r#"{"body": "panes"}"#, "a"));
    }

    /// #1198: a mod the layout draws needs no tab; one it lists where it draws none does.
    #[test]
    fn a_mod_is_shown_where_the_layout_draws_it() {
        let shown = |text: &str, may| parse("x", text).layout.unwrap().shows_mod("a", may);
        let shows = |text: &str| shown(text, true);
        let notices = r#"{"body": "panes", "parts": {"notifications": "mod:a"}}"#;
        assert!(shows(notices) && !shown(notices, false), "a mod that may not replace them");
        for text in [
            r#"{"body": {"row": ["panes", "mod:a"]}}"#,
            r#"{"body": {"row": ["panes"], "float": ["mod:a"]}}"#,
            r#"{"body": {"row": [{"block": "panes", "frame": {"header": {"mod": "a"}}}]}}"#,
            // Listed where it draws nothing, and in the panes' header.
            r#"{"body": {"row": [{"block": "panes", "frame": {"header": {"mod": "a"}}},
                {"tabs": ["activity", "mod:a"]}]}}"#,
        ] {
            assert!(shows(text), "{text}");
        }
        for text in [
            r#"{"body": "panes"}"#,
            r#"{"body": {"row": ["panes", "mod:b"]}}"#,
            r#"{"body": {"row": ["panes", {"tabs": ["activity", "mod:a"]}]}}"#,
            r#"{"body": {"row": [{"stack": ["tabs", "mod:a"]}, "panes"]}}"#,
            r#"{"body": "panes", "parts": {"links": ["mod:a"]}}"#,
        ] {
            assert!(!shows(text), "{text}");
        }
    }

    #[test]
    fn mod_blocks_are_reserved() {
        let p = parse("x", r#"{"body":{"row":["panes","mod:clock-2"]}}"#);
        let layout = p.layout.unwrap();
        assert_eq!(row(&layout)[1].kind, Kind::Block(Place::of(Block::Mod("clock-2".into()))));
        assert_eq!(Block::from_id("mod:"), None);
        assert_eq!(Block::from_id("mod:a/b"), None);
        assert_eq!(Block::Mod("clock-2".into()).id(), "mod:clock-2");
        assert_eq!(Block::Files.id(), "files");
    }

    #[test]
    fn the_default_layout_reads_clean() {
        let p = parse("default", DEFAULT_JSON);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let layout = p.layout.unwrap();
        assert_eq!(layout.name, "Default");
        assert!(layout.places(&Block::Workspaces) && !layout.places(&Block::Office));
        assert_eq!(layout.node("left").unwrap().size, Some(220.0));
        assert_eq!(layout.node("left").unwrap().hide_below, Some(800.0));
        assert!(layout.node("right").unwrap().hidden);
        assert_eq!(layout.header.first(), Some(&HeaderItem::Toggle("left".into())));
        assert_eq!(layout.header.last(), Some(&HeaderItem::Toggle("right".into())));
    }

    /// #956's review: a header left out is the default's, but a toggle of a node this body does
    /// not have would be a dead button.
    #[test]
    fn missing_header_drops_the_toggles_of_missing_nodes() {
        let p = parse("x", r#"{"body":{"row":["panes",{"id":"right","tabs":["files"]}]}}"#);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let header = p.layout.unwrap().header;
        assert!(!header.contains(&HeaderItem::Toggle("left".into())), "{header:?}");
        assert_eq!(header.last(), Some(&HeaderItem::Toggle("right".into())));
        assert_eq!(header.len(), default_layout().header.len() - 1);
    }

    /// Review focus: odd values load, at sizes the window can draw, each header item once.
    #[test]
    fn odd_values_load_sanely() {
        let text = r#"{"header":["brand","brand","space","space",{"toggle":"r"},{"toggle":"r"}],
            "body":{"row":["panes",{"id":"r","tabs":["files"],"size":9000},
            {"column":["memory"],"size":1e30}]}}"#;
        let p = parse("x", text);
        // the two sizes (the body is read first), the second brand and toggle
        assert_eq!(p.warnings.len(), 4, "{:?}", p.warnings);
        let size = &p.warnings[0].0;
        assert_eq!(size, "body.row[1].size: 9000 is more than 720, 720 is used");
        assert!(p.warnings[2].0.starts_with("header[1]: \"brand\" is in the header"));
        let layout = p.layout.unwrap();
        let header = [HeaderItem::Brand, HeaderItem::Space, HeaderItem::Space];
        assert_eq!(layout.header[..3], header);
        assert_eq!(layout.header[3..], [HeaderItem::Toggle("r".into())]);
        assert_eq!(row(&layout)[1].size, Some(720.0));
        assert_eq!(row(&layout)[2].size, Some(MAX_SIZE));
        let small = parse("x", r#"{"body":{"row":["panes",{"stack":["tabs"],"size":3}]}}"#);
        assert_eq!(row(&small.layout.unwrap())[1].size, Some(160.0));
    }

    #[test]
    fn bare_sidebar_blocks_take_the_sidebars_bounds() {
        use crate::sidebar::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH};
        let layout = parse("x", r#"{"body":{"row":["panes","workspaces"]}}"#).layout.unwrap();
        assert_eq!(bounds(&row(&layout)[1]), (SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH));
    }

    /// #940 (acceptance: an agent checks a layout with `preview_layout`): each block's box by the
    /// window's rules, what steps aside and why, the header's items, and a sketch.
    #[test]
    fn a_preview_gives_each_block_its_box_and_says_what_steps_aside() {
        let text = r#"{"name":"Focus","header":["brand","space",{"toggle":"right"}],
            "body":{"row":["panes",{"id":"right","tabs":["files","memory"],"size":360,
            "hideBelow":900},{"block":"mod:x","size":200}]}}"#;
        let layout = parse("focus", text).layout.unwrap();
        let panel = |b: &Block| !matches!(b, Block::Mod(_));
        let wide = preview("focus", &layout, 1600.0, 900.0, &panel, &Style::default());
        assert!(wide.starts_with("Layout \"focus\" (Focus) in a window 1600 × 900:\n"), "{wide}");
        assert!(wide.contains("Header: brand, space, toggle right\n"), "{wide}");
        // 1584 wide: the panel at its 360, a gap, the panes the rest.
        assert!(wide.contains("a panes: x 8, y 40, 1216 × 852\n"), "{wide}");
        assert!(wide.contains("b right (tabs files, memory): x 1232, y 40, 360 × 852\n"), "{wide}");
        assert!(wide.contains("- mod:x: nothing this version draws\n"), "{wide}");
        let sketch: Vec<&str> = wide.split("Sketch:\n").nth(1).unwrap().lines().collect();
        assert_eq!(sketch.len(), 16);
        assert!(sketch[0].chars().all(|c| c == '='), "the header");
        assert!(sketch[8].starts_with('a') && sketch[8].ends_with('b'), "{}", sketch[8]);
        let narrow = preview("focus", &layout, 800.0, 600.0, &panel, &Style::default());
        assert!(narrow.contains("a panes: x 8, y 40, 784 × 552\n"), "{narrow}");
        assert!(narrow.contains("- right (tabs files, memory): steps aside under 900 px\n"));
        assert!(!narrow.contains("b "), "{narrow}");
        let default = boxes(&default_layout(), 1280.0, 800.0, &|_| true, &Style::default()).0;
        assert!(default.iter().any(|b| b.name.starts_with("left")), "{default:?}");
    }

    /// #940: the guide lists every block, form and key the parser knows, and its examples read.
    #[test]
    fn the_guide_names_every_block_form_and_key() {
        let guide = guide();
        let words = [
            "name",
            "header",
            "body",
            "row",
            "column",
            "tabs",
            "stack",
            "block",
            "form",
            "open",
            "id",
            "size",
            "hidden",
            "hideBelow",
            "toggle",
            "brand",
            "newTab",
            "update",
            "space",
            "layouts",
            "board",
            "place",
            "drop",
            "window",
            "mod:<id>",
            "look",
            "frame",
            "float",
            "edge",
            "align",
            "peek",
            "parts",
            "notifications",
            "terminalMenu",
            "links",
            "activity",
        ];
        let blocks = BUILT_IN.iter().map(|(id, _)| *id);
        let looks = layout_look::KEYS.iter().chain(&layout_look::FRAME_KEYS).map(|(k, _)| *k);
        let words = words.into_iter().chain(looks);
        for word in words.chain(blocks) {
            assert!(guide.contains(&format!("`{word}`")), "{word} is not in the guide");
        }
        let examples: Vec<&str> = guide.split("```json\n").skip(1).collect();
        assert_eq!(examples.len(), 5);
        for example in examples {
            let text = example.split("\n```").next().unwrap();
            let p = parse("example", text);
            assert!(p.layout.is_ok() && p.warnings.is_empty(), "{text}: {p:?}");
        }
    }

    /// #996: `editor` is a block of the body only, drawn wherever it is, sized as the panes; in
    /// the header, in tabs or in a stack it refuses the file. The guide's IDE has it.
    #[test]
    fn the_editor_is_a_body_block() {
        let ide = parse("ide", IDE_JSON).layout.expect("the IDE example reads");
        assert!(!ide.way_to(&Block::Editor).is_empty(), "no editor in the IDE");
        assert!(!Block::Editor.can_be_pane());
        let node = |block: Block| Node {
            kind: Kind::Block(Place::of(block)),
            id: None,
            size: None,
            hidden: false,
            hide_below: None,
            key: String::new(),
            path: String::new(),
            look: Look::default(),
            floats: Vec::new(),
        };
        assert!(drawn(&node(Block::Editor), &|_| false));
        assert_eq!(bounds(&node(Block::Editor)), bounds(&node(Block::Panes)));
        for body in [
            r#"{"header": ["editor"], "body": "panes"}"#,
            r#"{"body": {"row": ["panes", {"tabs": ["editor"]}]}}"#,
            r#"{"body": {"row": ["panes", {"stack": ["editor"]}]}}"#,
        ] {
            let read = parse("x", body);
            let why = read.layout.expect_err(body).0;
            assert!(why.contains("\"editor\" cannot be in"), "{why}");
        }
        let guide = guide();
        assert!(guide.contains("an IDE") && guide.contains("\"editor\""));
    }

    /// Review focus: a window narrower than the fixed sizes draws nothing below 0.
    #[test]
    fn fit_line_never_goes_below_zero() {
        let children = [
            Child { size: Some(300.0), min: 220.0, shown: true },
            Child { size: None, min: 240.0, shown: true },
        ];
        for length in [-50.0, 0.0, 5.0, f32::NAN, f32::INFINITY] {
            let fit = fit_line(length, &children, 10.0);
            assert!(fit.iter().all(|w| w.is_finite() && *w >= 0.0), "{length}: {fit:?}");
        }
    }

    #[test]
    fn fit_line_shares_the_rest_and_skips_the_hidden() {
        let children = [
            Child { size: None, min: 240.0, shown: true },
            Child { size: Some(200.0), min: 160.0, shown: false },
            Child { size: None, min: 100.0, shown: true },
            Child { size: Some(300.0), min: 220.0, shown: true },
        ];
        // 1000 less 300 and two dividers: 680, shared by the two growing children.
        assert_eq!(fit_line(1000.0, &children, 10.0), [340.0, 0.0, 340.0, 300.0]);
        // 600: 300 + 20 + 340 = 660, 60 over: the fixed child gives them.
        assert_eq!(fit_line(600.0, &children, 10.0), [170.0, 0.0, 170.0, 240.0]);
    }

    /// #940: a node's state is kept by its id, else by where the file has it; the walks find
    /// every node, the way to a block, and which side of the panes a node is.
    #[test]
    fn nodes_are_keyed_and_found() {
        let text = r#"{"body":{"row":[{"id":"side","tabs":["files"]},
            {"column":["panes",{"block":"activity","size":240}]},{"stack":["account"]}]}}"#;
        let layout = parse("x", text).layout.unwrap();
        let keys: Vec<&str> = layout.nodes().iter().map(|n| n.key.as_str()).collect();
        let want = [
            "body",
            "#side",
            "body.row[1]",
            "body.row[1].column[0]",
            "body.row[1].column[1]",
            "body.row[2]",
        ];
        assert_eq!(keys, want);
        let way: Vec<&str> =
            layout.way_to(&Block::Activity).iter().map(|n| n.key.as_str()).collect();
        assert_eq!(way, ["body", "body.row[1]", "body.row[1].column[1]"]);
        assert_eq!(layout.way_to(&Block::Files).last().map(|n| n.key.as_str()), Some("#side"));
        assert!(layout.way_to(&Block::Memory).is_empty());
        assert!(layout.before_panes("side"));
        let right = parse("x", r#"{"body":{"row":["panes",{"id":"r","tabs":["files"]}]}}"#);
        assert!(!right.layout.unwrap().before_panes("r"));
        assert_eq!(Block::Forwards.name(), "Port forwards");
        assert_eq!(Block::Mod("notes".into()).name(), "notes");
    }

    /// #993: a mod's card names where the layout in use shows its tab.
    #[test]
    fn a_mods_place_follows_the_layout() {
        let read = |text: &str| parse("t", text).layout.expect("a layout");
        assert_eq!(read(DEFAULT_JSON).mod_place(), "Tab in the right panel");
        let left = read(r#"{"body":{"row":[{"id":"left","tabs":["activity","files"]},"panes"]}}"#);
        assert_eq!(left.mod_place(), "Tab in the left panel");
        // Its side, not its name.
        let named = read(r#"{"body":{"row":[{"id":"right","tabs":["activity"]},"panes"]}}"#);
        assert_eq!(named.mod_place(), "Tab in the left panel");
        let under = read(r#"{"body":{"column":["panes",{"tabs":["activity"]}]}}"#);
        assert_eq!(under.mod_place(), "Tab beside Activity");
        let nested =
            read(r#"{"body":{"row":["panes",{"column":[{"tabs":["activity"]},"files"]}]}}"#);
        assert_eq!(nested.mod_place(), "Tab beside Activity");
        // A header item of a mod draws nothing, nor Activity alone.
        let button = read(r#"{"header":["brand","space","mod:ci"],"body":{"row":["panes"]}}"#);
        assert_eq!(button.mod_place(), NO_MOD_PLACE);
        let alone = read(r#"{"body":{"row":["panes",{"block":"activity"}]}}"#);
        assert_eq!(alone.mod_place(), NO_MOD_PLACE);
    }

    /// #1026: an agent that shares one writes its recipe and picture as the guide says.
    #[test]
    fn the_guide_says_how_to_share_with_a_recipe_and_a_picture() {
        let guide = guide_with(true);
        assert!(guide.contains(&crate::gallery::sharing_guide("layout")), "{guide}");
        assert!(!guide_with(false).contains("Sharing it with the gallery"));
    }
}
