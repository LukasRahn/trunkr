//! Settings Sync, UI-free: the zero-knowledge vault, its recovery key, the payload with its 3-way
//! merge, whether a vault goes back to this device's copy of it (`lineage`), that sealed copy, where
//! synced entries came from, the per-area report of a sync, and Claude Code's memory notes (#280):
//! their merge (`memory`), their base on this device (`memory_store`) and their round
//! (`manager::memory`); and theme files (#943, `themes`).

pub mod copy;
pub mod lineage;
pub mod manager;
pub mod memory;
pub mod memory_store;
pub mod origin;
pub mod payload;
pub mod recovery;
pub mod report;
pub mod reset;
pub mod store;
pub mod themes;
pub mod vault;
