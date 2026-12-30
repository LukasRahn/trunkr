//! The config on disk: the app's own data folder, the config's file format, and the local logs.
//! UI-free, so `cargo test` covers all of it.

pub use trunkr_secrets::atomic;
pub mod folder_move;
pub mod format;
pub mod instance;
pub mod log;
pub mod paths;
pub mod rename;
pub mod repair;
pub mod store;
