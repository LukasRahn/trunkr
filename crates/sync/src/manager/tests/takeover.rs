//! A device whose data folder gets the app's new name between two rounds
//! (`trunkr_config::rename`): its merge base, its key and its reset marker lie on disk and move
//! with it, so the next round finds a device that changed nothing.

use std::fs;
use std::path::Path;

use trunkr_config::format::to_pretty;
use trunkr_config::rename::{Places, config_path, settle};
use trunkr_config::repair::Platform;
use trunkr_config::store::ConfigFile;
use trunkr_core::names;
use trunkr_secrets::SafeStorage;

use super::*;
use crate::reset::MarkerReset;

/// The folders of a made-up older install, its data folder made.
fn places(root: &Path) -> Places {
    let places = Places {
        data: root.join(names::DATA_DIR),
        old_data: root.join(names::OLD_DATA_DIR),
        home: root.join(names::HOME_DIR),
        old_home: root.join(names::OLD_HOME_DIR),
    };
    fs::create_dir_all(&places.old_data).unwrap();
    places
}

/// What seals the vaults of data folder `dir`: on Windows its own key, which lies in it. Elsewhere
/// that is the OS keystore's, which no test touches: `kept` stands in for it.
fn storage(dir: &Path, kept: &Arc<SafeStorage>) -> Arc<SafeStorage> {
    if cfg!(windows) { Arc::new(SafeStorage::open(dir).unwrap()) } else { kept.clone() }
}

/// `d` as a start of the app on data folder `dir` has it: the config, the vault's store and the
/// marker read from there.
fn start(d: &Device, dir: &Path, kept: &Arc<SafeStorage>) -> Arc<SyncManager> {
    let config = config_path(dir);
    let file = ConfigFile::open(&config, Platform::current());
    let fell_back = file.fallback != trunkr_config::store::Fallback::None;
    *d.cfg.lock().unwrap() = file.config;
    let mut deps = d.deps.clone();
    deps.vaults = Arc::new(FileVaults { data_dir: dir.into(), storage: storage(dir, kept) });
    deps.config_reset = Some(Arc::new(MarkerReset::open(&config, fell_back, false)));
    let mgr = Arc::new(SyncManager::new(deps));
    mgr.set_account(Some(ACCOUNT));
    mgr
}

fn save(d: &Device, dir: &Path) {
    fs::write(dir.join(names::OLD_CONFIG_FILE), to_pretty(&d.config())).unwrap();
}

#[test]
fn a_round_after_the_folders_moved_deletes_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let kept = Arc::new(SafeStorage::with_random_key());
    let a = device(&s, &c, "ocean");
    a.add_ssh("web");
    a.add_ssh("db");
    a.add_login("work", None);
    save(&a, &places.old_data);
    let mgr = start(&a, &places.old_data, &kept);
    mgr.setup(PASS).expect("setup");
    mgr.trust_device().unwrap();
    save(&a, &places.old_data);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["web", "db"]);

    let moved = settle(&places, false, &|_| false, &mut |_| {}).unwrap();
    assert_eq!(moved.data_dir, places.data);
    let (rev, puts) = (s.rev(), s.puts());
    let mgr = start(&a, &places.data, &kept);
    mgr.sync_now();
    assert_eq!(mgr.state().status, Status::Synced);
    assert_eq!((s.rev(), s.puts()), (rev, puts), "nothing changed, so nothing is pushed");
    assert_eq!(a.ssh_ids(), ["web", "db"]);
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["web", "db"]);
    // And the base came along: what goes here from now on goes everywhere.
    a.edit(|c| drop(c["sshProfiles"].as_array_mut().unwrap().remove(0)));
    mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["db"]);
}

/// The config was reset to defaults, with its marker, and the start that renames them ends right
/// after the marker: the defaults must not pass for the user's wish.
#[test]
fn a_reset_stays_one_through_a_stop_between_the_marker_and_the_config() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let root = tempfile::tempdir().unwrap();
    let places = places(root.path());
    let kept = Arc::new(SafeStorage::with_random_key());
    let a = device(&s, &c, "ocean");
    a.add_ssh("web");
    save(&a, &places.old_data);
    let mgr = start(&a, &places.old_data, &kept);
    mgr.setup(PASS).expect("setup");
    mgr.trust_device().unwrap();
    let old_config = places.old_data.join(names::OLD_CONFIG_FILE);
    MarkerReset::open(&old_config, true, false);
    fs::write(&old_config, "{}").unwrap();

    // The folder moves first, then the marker in it.
    let mut changes = 0;
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        settle(&places, false, &|_| false, &mut |_| {
            changes += 1;
            if changes == 2 {
                std::panic::resume_unwind(Box::new("off"));
            }
        })
        .map(|run| run.data_dir)
    }));
    let dir = &places.data;
    let marker = trunkr_config::paths::sync_reset_marker(&dir.join(names::CONFIG_FILE));
    let left = dir.join(names::OLD_CONFIG_FILE);
    assert!(stopped.is_err() && marker.is_file() && left.is_file(), "only the marker moved");
    for finish in [false, true] {
        // On the folder as the stop left it (a run beside the app, say), then once all is moved.
        if finish {
            settle(&places, false, &|_| false, &mut |_| {}).unwrap();
        }
        let mgr = start(&a, dir, &kept);
        assert_eq!(a.ssh_ids(), Vec::<String>::new());
        mgr.sync_now();
        assert_eq!(a.ssh_ids(), ["web"], "the server's came back (finished: {finish})");
        assert!(s.payload(PASS).to_string().contains("web"), "nothing deleted fleet-wide");
        // The reset again, for the finished one.
        MarkerReset::open(&config_path(dir), true, false);
    }
}
