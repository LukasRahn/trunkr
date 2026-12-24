//! The config reset that outlives its session: a config that fell back to defaults is no opinion of
//! the user's, so for each account it stays [`ConfigReset::pending`] until that account's
//! reconciling round ran.
//!
//! A marker beside the config (`<config>.sync-reset`) carries it across restarts: the first
//! autosave writes the defaults as an ordinary, readable file, and without the marker the next
//! start would read them as the user's and push the mass deletion after all. An unreadable file
//! needs it as much: that session's rounds advance the merge base in memory, and the file's old
//! content would read as "deleted" against it at the next start.
//!
//! The marker lists the accounts that HAVE reconciled since the reset, by [`account_key`], never
//! the email; any other account is pending. It is never deleted on its own (an account that first
//! syncs long after the reset still needs its union round), only restarted by the next fallback.
//! An unreadable marker counts as empty: the safe direction.
//!
//! Both files had other names once, and a start renames them one after the other
//! (`trunkr_config::rename`): the marker is read under either name, wherever that start ended.

use crate::manager::ConfigReset;
use crate::store::account_key;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::{other_reset_marker, sync_reset_marker};

/// The config's reset, as the manager reads it.
pub struct MarkerReset {
    marker: PathBuf,
    /// `None`: no reset, nothing is ever pending.
    done: Option<Mutex<BTreeSet<String>>>,
    /// The config file is not written this session: a reconciled round changed only the config
    /// in memory, so the next start must still treat the account as reset.
    read_only: bool,
}

fn read_marker(marker: &Path) -> Option<BTreeSet<String>> {
    // Only a marker known to be absent means no reset: one that cannot be checked is read as
    // there, as an unreadable one is.
    if marker.try_exists().is_ok_and(|there| !there) {
        return None;
    }
    let parsed = std::fs::read(marker).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let keys = parsed.as_ref().and_then(|p| p.get("reconciled")).and_then(Value::as_array);
    Some(keys.into_iter().flatten().filter_map(|k| k.as_str().map(Into::into)).collect())
}

/// Best effort: the set in memory still holds this session.
fn write_marker(marker: &Path, done: &BTreeSet<String>) {
    let text = json!({ "reconciled": done.iter().collect::<Vec<_>>() }).to_string();
    if let Err(e) = write_atomic(marker, text.as_bytes()) {
        log::warn!("sync: the config reset marker was not written: {e}");
    }
}

impl MarkerReset {
    /// The reset of the config at `config`. `fell_back`: this start ran on defaults (missing,
    /// corrupt or unreadable), which restarts the marker; `read_only`: the file is not written
    /// this session (it could not be read).
    pub fn open(config: &Path, fell_back: bool, read_only: bool) -> MarkerReset {
        let marker = sync_reset_marker(config);
        let from_disk = if fell_back {
            None
        } else {
            read_marker(&marker).or_else(|| read_marker(&other_reset_marker(config)?))
        };
        let done = if fell_back {
            let done = BTreeSet::new();
            write_marker(&marker, &done);
            Some(done)
        } else {
            from_disk
        };
        MarkerReset { marker, done: done.map(Mutex::new), read_only }
    }
}

impl ConfigReset for MarkerReset {
    fn pending(&self, account: &str) -> bool {
        let Some(done) = &self.done else { return false };
        !done.lock().unwrap_or_else(|e| e.into_inner()).contains(&account_key(account))
    }

    fn reconciled(&self, account: &str) {
        let Some(done) = &self.done else { return };
        let mut done = done.lock().unwrap_or_else(|e| e.into_inner());
        if done.insert(account_key(account)) && !self.read_only {
            write_marker(&self.marker, &done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::names;

    #[test]
    fn a_clean_start_without_a_marker_is_never_pending() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(names::CONFIG_FILE);
        let r = MarkerReset::open(&config, false, false);
        assert!(!r.pending("ann@b.de"));
        r.reconciled("ann@b.de");
        assert!(!sync_reset_marker(&config).exists());
    }

    #[test]
    fn a_fallback_is_pending_per_account_until_its_round_and_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(names::CONFIG_FILE);
        let r = MarkerReset::open(&config, true, false);
        assert!(r.pending("ann@b.de") && r.pending("bob@b.de"));
        // The email as it is normalized: the same account.
        r.reconciled(" Ann@B.de");
        assert!(!r.pending("ann@b.de") && r.pending("bob@b.de"));
        let text = std::fs::read_to_string(sync_reset_marker(&config)).unwrap();
        assert!(!text.contains("ann"), "never the email on disk: {text}");
        // The next start read the defaults as an ordinary file: the marker still holds.
        let again = MarkerReset::open(&config, false, false);
        assert!(!again.pending("ann@b.de") && again.pending("bob@b.de"));
        // A new fallback restarts it.
        let fresh = MarkerReset::open(&config, true, false);
        assert!(fresh.pending("ann@b.de"));
    }

    /// A start that takes an older install over ended between the marker's rename and the config's,
    /// or could not rename one of them.
    #[test]
    fn the_marker_is_read_under_either_name() {
        for (config, marker) in [
            (names::OLD_CONFIG_FILE, names::CONFIG_FILE),
            (names::CONFIG_FILE, names::OLD_CONFIG_FILE),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (config, marker) = (dir.path().join(config), dir.path().join(marker));
            MarkerReset::open(&marker, true, false).reconciled("bob@b.de");
            let r = MarkerReset::open(&config, false, false);
            assert!(r.pending("ann@b.de") && !r.pending("bob@b.de"));
            r.reconciled("ann@b.de");
            let again = MarkerReset::open(&config, false, false);
            assert!(!again.pending("ann@b.de") && !again.pending("bob@b.de"));
        }
    }

    #[test]
    fn a_read_only_session_keeps_the_account_pending_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(names::CONFIG_FILE);
        let r = MarkerReset::open(&config, true, true);
        r.reconciled("ann@b.de");
        assert!(!r.pending("ann@b.de"));
        assert!(MarkerReset::open(&config, false, false).pending("ann@b.de"));
    }

    #[test]
    fn an_unreadable_marker_counts_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(names::CONFIG_FILE);
        std::fs::write(sync_reset_marker(&config), "{torn").unwrap();
        assert!(MarkerReset::open(&config, false, false).pending("ann@b.de"));
    }
}
