//! The main window's measures and the blocks a pane can show instead of a terminal (#940): the
//! lists and panels that also have a place of their own in the window.

use serde_json::{Map, Value};

/// The title bar's height, and the gap around the body's cards and between them.
pub const HEADER_HEIGHT: f32 = 40.0;
pub const GAP: f32 = 8.0;

/// A part of the window a pane can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    Workspaces,
    Memory,
    Files,
    Activity,
    Office,
    Sftp,
    Forwards,
    Smoke,
    Prompts,
}

const BLOCKS: [(&str, Block); 9] = [
    ("workspaces", Block::Workspaces),
    ("memory", Block::Memory),
    ("files", Block::Files),
    ("activity", Block::Activity),
    ("office", Block::Office),
    ("sftp", Block::Sftp),
    ("forwards", Block::Forwards),
    ("smoke", Block::Smoke),
    ("prompts", Block::Prompts),
];

impl Block {
    /// As a pane's leaf names it.
    pub fn id(self) -> &'static str {
        BLOCKS.iter().find(|(_, b)| *b == self).map_or("", |(id, _)| id)
    }

    /// The block a pane's leaf names `id`; `None` for one this version does not know.
    pub fn from_id(id: &str) -> Option<Block> {
        BLOCKS.iter().find(|(k, _)| *k == id).map(|(_, b)| *b)
    }

    /// As a title or a tip names it.
    pub fn name(self) -> &'static str {
        match self {
            Block::Workspaces => "Workspaces",
            Block::Memory => "Memory",
            Block::Files => "Files",
            Block::Activity => "Activity",
            Block::Office => "Office",
            Block::Sftp => "SFTP",
            Block::Forwards => "Port forwards",
            Block::Smoke => "Smoke tests",
            Block::Prompts => "Prompts",
        }
    }

    /// The leaf fields a pane of it carries.
    pub fn leaf_fields(self) -> Map<String, Value> {
        Map::from_iter([("block".to_owned(), self.id().into())])
    }
}

/// Whether a pane's leaf shows a block instead of a terminal: it carries `block`, known to this
/// version or not, so it never gets a shell.
pub fn is_block_leaf(leaf: &Value) -> bool {
    leaf.get("block").is_some_and(|b| !b.is_null())
}

/// The block a pane's leaf shows (`{"block": "office"}`); `None` for a terminal's leaf and a
/// block this version does not know.
pub fn pane_block(leaf: &Value) -> Option<Block> {
    Block::from_id(leaf.get("block")?.as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_with_a_block_shows_it_and_gets_no_shell() {
        use serde_json::json;
        let office = json!({"type": "leaf", "id": "pane-7", "block": "office"});
        assert!(is_block_leaf(&office) && crate::agent_pane::needs_no_shell(&office));
        assert_eq!(pane_block(&office), Some(Block::Office));
        // One this version does not know, and one no pane shows.
        for id in ["panes", "tabs", "nope"] {
            let leaf = json!({"type": "leaf", "block": id});
            assert_eq!(pane_block(&leaf), None, "{id}");
            assert!(crate::agent_pane::needs_no_shell(&leaf), "{id} gets a shell");
        }
        assert!(!is_block_leaf(&json!({"type": "leaf", "block": null})));
        for (_, block) in BLOCKS {
            assert_eq!(pane_block(&Value::Object(block.leaf_fields())), Some(block));
        }
    }
}
