//! The agent pane (#360, flag `ACP_PANE`): a pane that runs a coding agent over ACP
//! (`manifold_acp`) and draws its conversation instead of a terminal. This is its pure half:
//! what a leaf stores. A leaf carrying `acp` never gets a shell, in any build.
//!
//! `acp` is `{}` until an agent is picked, then `{"agent": "<id>"}`. The id comes from disk or
//! another device: it is only looked up in the list of known agents, never run as a command.

use serde_json::{Value, json};

use crate::tree::Node;

/// How many agent panes may run at once, across every tab: each is a process of its own.
pub const MAX_AGENT_PANES: usize = 8;

/// Whether a leaf is an agent pane: it carries `acp` (any value but `null`).
pub fn is_agent_leaf(leaf: &Node) -> bool {
    leaf.get("acp").is_some_and(|v| !v.is_null())
}

/// Whether a leaf gets no shell: a browser, an agent or a block's pane (#940).
pub fn needs_no_shell(leaf: &Node) -> bool {
    crate::browser_pane::is_browser_leaf(leaf)
        || is_agent_leaf(leaf)
        || crate::window_layout::is_block_leaf(leaf)
}

/// The agent a leaf's `acp` names, if it is a plausible id (lowercase letters, digits, `-`).
pub fn agent_of(acp: &Value) -> Option<&str> {
    let id = acp.get("agent")?.as_str()?;
    let plausible = !id.is_empty()
        && id.len() <= 32
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    plausible.then_some(id)
}

/// What a leaf stores for agent `agent`, or for none picked yet.
pub fn leaf_state(agent: Option<&str>) -> Value {
    match agent {
        Some(id) => json!({"agent": id}),
        None => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_with_acp_is_an_agent_pane_and_gets_no_shell() {
        assert!(is_agent_leaf(&json!({"type": "leaf", "id": "a", "acp": {}})));
        assert!(!is_agent_leaf(&json!({"type": "leaf", "id": "a", "acp": null})));
        assert!(!is_agent_leaf(&json!({"type": "leaf", "id": "a"})));
        assert!(needs_no_shell(&json!({"type": "leaf", "acp": {"agent": "opencode"}})));
        assert!(needs_no_shell(&json!({"type": "leaf", "browser": {"url": ""}})));
        assert!(!needs_no_shell(&json!({"type": "leaf", "id": "a"})));
    }

    #[test]
    fn only_a_plausible_agent_id_is_taken() {
        assert_eq!(agent_of(&leaf_state(Some("opencode"))), Some("opencode"));
        assert_eq!(agent_of(&leaf_state(None)), None);
        for bad in ["", "Open", "rm -rf /", "../x", &"a".repeat(33)] {
            assert_eq!(agent_of(&json!({"agent": bad})), None, "{bad}");
        }
        assert_eq!(agent_of(&json!({"agent": 3})), None);
        assert_eq!(agent_of(&json!("opencode")), None);
    }
}
