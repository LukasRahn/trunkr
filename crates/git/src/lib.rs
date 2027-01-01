//! Git for the app: how a call runs ([`run`]), the trust gate that keeps a folder the user merely
//! opened from running code through git ([`service`], [`trust`], [`preflight`]), and what is asked
//! of a repository: its status, branches, worktrees and diffs, its changes and what is done with
//! them (tick, commit, discard, stash), its history, what goes to and comes from its remotes, what is
//! next there and doing it ([`steps`]), its pull request at GitHub ([`github`], [`checks`], [`pulls`]) and
//! what is left to do once that is merged ([`finish`]), and the notes on its changes for an agent.
//! Of many worktrees also which are behind ([`follow`]) and which change the same lines ([`clash`]).
//! Beside git: what a new worktree gets ([`setup`]), one command of the user's that runs there
//! ([`task`]), and what can go of many ([`tidy`]). And its files by name and by what they hold
//! ([`search`]).

pub mod agent_folder;
pub mod both;
pub mod branches;
pub mod brief;
pub mod changes;
pub mod checks;
pub mod clash;
pub mod clone;
pub mod diff;
pub mod discard;
pub mod drafts;
pub mod finish;
mod folder_links;
pub mod folder_move;
pub mod follow;
pub mod github;
pub mod graph;
pub mod history;
pub mod ignore;
mod in_the_way;
pub mod looked;
mod merged;
pub mod news;
pub mod notes;
pub mod operation;
pub mod preflight;
pub mod pull_brief;
pub mod pulls;
pub mod refresh;
pub mod remote;
pub mod removal;
pub mod revert;
pub mod run;
pub mod search;
pub mod service;
pub mod setup;
pub mod stash;
pub mod status;
pub mod steps;
pub mod talk;
pub mod task;
pub mod ticks;
pub mod tidy;
pub mod tree;
pub mod trust;
pub mod unpushed;
pub mod whole;
pub mod work;
pub mod worktrees;
