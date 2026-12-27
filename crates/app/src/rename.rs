//! Which folders a start works on, and the one instance per data folder: an install under the app's
//! former name is taken over first (`trunkr_config::rename`), by the run that owns the user's
//! folders. A scripted run, the gallery and a `--data-dir` move none: they work on what is in use.
//! The user sees nothing of it; `rename.json` in the data folder says what moved.

use std::path::{Path, PathBuf};

use trunkr_config::instance::{self, Instance};
use trunkr_config::paths;
use trunkr_config::rename::{self, Places, Settled};
use trunkr_config::repair::Config;
use trunkr_core::names;

/// What the start works on.
pub struct Start {
    /// `None`: this system has no config folder.
    pub data_dir: Option<PathBuf>,
    /// The data folder's one instance, where this run owns it.
    pub instance: Option<Instance>,
    /// The folders that moved, now or at an earlier start, from and to; only for the owner.
    moved: Vec<(PathBuf, PathBuf)>,
}

/// Settles the folders: right after the home is chosen and before anything reads one of them.
/// `data_dir`: `--data-dir`. `owns`: this run is the user's session. `relaunched`: a quitting
/// instance started it, so it waits for that one's end. Ends the process where another instance
/// runs, which then comes forward.
pub fn start(data_dir: Option<&Path>, owns: bool, relaunched: bool) -> Start {
    let places = Places::of_this_user();
    let mut said = Vec::new();
    let mut say = |line: String| {
        log::info!("{line}");
        said.push(line);
    };
    let (dir, instance, moved) = match (data_dir, &places) {
        (None, Some(places)) if owns => {
            let settled = settle(places, relaunched, &mut say);
            paths::use_old_home(settled.old_home);
            let moved = places.moved();
            if cfg!(target_os = "macos")
                && settled.data_dir == places.data
                && let Some(home) = paths::home_dir()
            {
                let webkit = home.join("Library").join("WebKit");
                let panes = settled.data_dir.join(crate::browser_pane::FOLDER);
                rename::move_page_stores(&webkit, crate::APP_ID, &panes, &mut say);
            }
            // The setups the former app downloaded: with it gone, nobody else would delete them.
            // The one that brought this app may still run from there; the next start takes it.
            if settled.data_dir == places.data
                && !crate::pulse::former_app_here()
                && let Some(local) = paths::local_data_dir()
            {
                rename::remove_unused(&local.join(names::OLD_UPDATER_DIR), &mut say);
            }
            (settled.data_dir, settled.instance, moved)
        }
        (None, _) => {
            let in_use = places.as_ref().map(Places::in_use);
            paths::use_old_home(in_use.as_ref().is_some_and(|(_, old_home)| *old_home));
            let Some(dir) = in_use.map(|(dir, _)| dir).or_else(paths::native_dir) else {
                return Start { data_dir: None, instance: None, moved: Vec::new() };
            };
            // Owner-only before anything lands in it; a `--data-dir` keeps the rights it has.
            if let Err(e) = paths::create_private_dir(&dir) {
                log::warn!("{}: {e}", dir.display());
            }
            let instance = owns.then(|| claim(&dir, relaunched)).flatten();
            (dir, instance, Vec::new())
        }
        (Some(dir), places) => {
            paths::use_old_home(places.as_ref().is_some_and(|p| p.in_use().1));
            let instance = owns.then(|| claim(dir, relaunched)).flatten();
            // The names in it follow all the same, unless an app is at work on it.
            if instance.is_some() || !instance::is_held(dir) {
                rename::config_names(dir, &mut say);
            }
            (dir.to_owned(), instance, Vec::new())
        }
    };
    if !said.is_empty() {
        rename::keep_log(&dir, &said);
    }
    Start { data_dir: Some(dir), instance, moved }
}

impl Start {
    /// The folders the config keeps that moved, in `config`; `true` when one was, for the owner to
    /// save.
    pub fn move_folders(&self, config: &mut Config) -> bool {
        !self.moved.is_empty() && trunkr_core::rename::move_folders(config, &self.moved)
    }
}

/// The data folder in use, for a debug run that opens nothing (`--update-now`).
#[cfg(debug_assertions)]
pub fn data_dir_in_use() -> Option<PathBuf> {
    Places::of_this_user().map(|p| p.in_use().0).or_else(paths::native_dir)
}

/// This user's data folders and folders in the home, for "Delete my data": an older install's too.
/// Its folder in the home only beside its data folder, though: on its own it is the accounts of the
/// app before that one, which never were this app's.
pub fn user_folders() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let Some(places) = Places::of_this_user() else {
        let one = |dir: Option<PathBuf>| dir.into_iter().collect();
        return (one(paths::native_dir()), one(paths::trunkr_home()));
    };
    let mut homes = vec![places.home];
    if places.old_data.exists() {
        homes.push(places.old_home);
    }
    (vec![places.data, places.old_data], homes)
}

/// The takeover. Another start may be moving the folder this one just found an app on: then its
/// answer is not to be had there, and this one looks again.
fn settle(places: &Places, relaunched: bool, say: &mut dyn FnMut(String)) -> Settled {
    let mut look = || rename::settle(places, relaunched, &crate::holders::any_runs, say);
    let settled = look().or_else(|running| match instance::hand_over(&running) {
        Ok(()) => std::process::exit(0),
        Err(_) => look(),
    });
    settled.unwrap_or_else(|running| hand_over(&running))
}

/// The data folder's one instance: every instance saves the whole config it holds, so a second one
/// would undo the first one's changes (#166). A second start brings the running app forward and
/// ends here. Without a lock to be had (a read-only folder), the app runs as before.
fn claim(dir: &Path, relaunched: bool) -> Option<Instance> {
    match instance::claim(dir, relaunched) {
        Ok(Some(own)) => Some(own),
        Ok(None) => hand_over(dir),
        Err(e) => {
            log::warn!("no instance lock in {}: {e}", dir.display());
            None
        }
    }
}

/// The app running on `dir` comes forward, and this start ends.
fn hand_over(dir: &Path) -> ! {
    match instance::hand_over(dir) {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            log::error!("another Trunkr runs on {}, no answer: {e}", dir.display());
            std::process::exit(1)
        }
    }
}
