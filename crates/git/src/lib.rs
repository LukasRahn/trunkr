//! Git in the pane: the badge's status, its menu (branches, pull, worktrees) and the trust gate
//! that keeps a folder the user merely opened from running code through git.

pub mod agent_folder;
pub mod preflight;
pub mod service;
pub mod status;
pub mod trust;
pub mod worktrees;
