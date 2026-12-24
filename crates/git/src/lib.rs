//! Git in the pane: the badge's status, its menu (branches, pull, worktrees) and the trust gate
//! that keeps a folder the user merely opened from running code through git. Ported from
//! Electron's `src/shared/git-status.ts`, `git-worktrees.ts`, `repo-trust.ts`,
//! `src/main/repo-trust-store.ts` and `git-service.ts` (1d9af70f).

pub mod agent_folder;
pub mod lanes;
pub mod preflight;
pub mod service;
pub mod status;
pub mod trust;
pub mod worktrees;
