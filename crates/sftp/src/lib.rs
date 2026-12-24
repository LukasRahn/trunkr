//! The SFTP browser's engine, UI-free (#21, part B; Electron's `src/main/sftp/` at 1d9af70f).
//!
//! **SSH is the system's own `ssh`, not a library.** A host is opened as `ssh … -s <host> sftp`, as
//! OpenSSH's `sftp` itself does, and this crate speaks the SFTP protocol over its pipes
//! ([`wire`], [`session`]). So everything the terminal pane gets from ssh holds here unchanged and
//! is not re-implemented: the user's ssh_config (`ProxyJump`, `IdentityFile`, `Match`), the agent,
//! key passphrases, keyboard-interactive, and the host key check against the user's
//! `known_hosts` (an unknown key is asked about, a changed one refused, `StrictHostKeyChecking`
//! as the user set it). Every question ssh asks goes through `SSH_ASKPASS` (the askpass broker,
//! #20), which the app answers with a dialog. Electron needed `ssh2` and a host key verifier of
//! its own (gotcha 28a); this side has neither, so neither can be got wrong.
//!
//! What stays this crate's job (gotcha 28c): server-chosen names are hostile ([`fs`] leaves out
//! what cannot be addressed and counts it; the transfer engine checks every destination segment
//! and skips, never repairs), a walk follows no link inside a folder, and a user's file is never
//! opened for writing: a transfer writes `.manifold-part-…` and renames it into place.

pub mod connect;
pub mod engine;
pub mod fs;
pub mod paste;
pub mod session;
pub mod text;
pub mod wire;

pub use fs::{Fs, FsStat, Listing, LocalFs, RemoteFs};
pub use session::{Error, ErrorKind, Result, Session};

use std::sync::{Mutex, MutexGuard, PoisonError};

/// A poisoned lock still holds what the thread that panicked left consistent: one transfer's
/// panic must not take the session or the queue down with it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
