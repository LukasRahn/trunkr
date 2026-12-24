//! Git for the app: how a call runs ([`run`]), the trust gate that keeps a folder the user merely
//! opened from running code through git ([`service`], [`trust`], [`preflight`]), and what is asked
//! of a repository: its status, branches, worktrees and diffs.

pub mod agent_folder;
pub mod branches;
pub mod diff;
pub mod preflight;
pub mod run;
pub mod service;
pub mod status;
pub mod trust;
pub mod worktrees;
