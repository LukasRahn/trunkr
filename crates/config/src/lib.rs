//! The config on disk: the app's own data folder, the config's file format, and the local logs.
//! UI-free, so `cargo test` covers all of it.

pub use manifold_secrets::atomic;
pub mod format;
pub mod instance;
pub mod log;
pub mod paths;
pub mod repair;
pub mod store;
