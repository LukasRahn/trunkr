//! Updates in the app (#34): the one [`Updater`] of an installed release, its status as a global
//! the title bar and Settings read, its clock (a look [`INITIAL_DELAY`] after the start, then every
//! [`BACKGROUND_POLL`], and on a window's focus), and the install: silently on an ordinary quit,
//! and with a restart after the user's "Restart & update". On macOS the install swaps the app's own
//! bundle (`trunkr_update::mac`). Every updater call blocks, so each runs on a thread of its own.
//!
//! Only a build of the release workflow updates itself (it sets `TRUNKR_RELEASE` for the build):
//! any other build, at version 0.0.0, would take the newest release for an update. A debug build
//! still can, against a test feed (`TRUNKR_UPDATE_URL`, [`Endpoint::resolve`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use trunkr_core::names;

use gpui::{App, Global, Task};
use trunkr_config::log::append_rotating_log;
use trunkr_config::paths::{home_dir, local_data_dir};
use trunkr_update::status::{Unavailable, UpdateStatus};
use trunkr_update::updater::{
    BACKGROUND_POLL, Endpoint, HttpFetch, INITIAL_DELAY, MacTarget, Updater,
};

/// The running build's version (the release workflow writes it into this crate's Cargo.toml).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASE_BUILD: bool = option_env!("TRUNKR_RELEASE").is_some();
/// The updater's journal in the data folder.
const LOG_FILE: &str = "updates.log";
/// The macOS swap helper's log in the data folder.
const MAC_SWAP_LOG: &str = "mac-swap.log";

pub struct Updates {
    /// `None` where nothing updates: the status says why.
    updater: Option<Arc<Updater>>,
    pub status: UpdateStatus,
    /// The quit under way is the user's "Restart & update": the installer starts the app again.
    relaunch: bool,
}

impl Global for Updates {}

/// The updater's status; a dev build's when there is none.
pub fn status(cx: &App) -> UpdateStatus {
    cx.try_global::<Updates>().map_or_else(
        || UpdateStatus::idle(VERSION, Some(Unavailable::DevBuild)),
        |u| u.status.clone(),
    )
}

/// Where this build's updater gets its releases and keeps its installers, or why it has none.
fn plan() -> Result<(Endpoint, PathBuf), Unavailable> {
    let dev = cfg!(debug_assertions);
    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let test_feed = dev && set("TRUNKR_UPDATE_URL").is_some();
    // At 0.0.0 (no version written in) any release counts as newer: only a test feed then.
    if !test_feed && (!RELEASE_BUILD || VERSION == "0.0.0") {
        return Err(Unavailable::DevBuild);
    }
    // Windows' installer and macOS's dmg; Linux has no update channel yet (#35).
    let root = updater_dir().filter(|_| cfg!(any(windows, target_os = "macos")));
    let root = root.ok_or(Unavailable::Platform)?;
    let endpoint = Endpoint::resolve(dev, |k| std::env::var(k).ok());
    Ok((endpoint, root.join("pending")))
}

/// The updater's own folder: per user, never roaming, as an installer is big. Deleted with the
/// user's data (`--delete-user-data`).
pub fn updater_dir() -> Option<PathBuf> {
    local_data_dir().map(|local| local.join(names::UPDATER_DIR))
}

/// [`updater_dir`] and an older install's, for the uninstall. A build being worked on has neither.
pub fn updater_dirs() -> Vec<PathBuf> {
    let local = local_data_dir().filter(|_| !trunkr_config::paths::is_dev());
    let names = [names::UPDATER_DIR, names::OLD_UPDATER_DIR];
    local.map(|local| names.map(|name| local.join(name)).into()).unwrap_or_default()
}

/// The updater's lines: the app's log, and `updates.log` in the data folder `dir`.
fn journal(dir: Option<PathBuf>) -> Box<dyn Fn(&str) + Send + Sync> {
    let file = dir.map(|d| d.join(LOG_FILE));
    Box::new(move |line: &str| {
        log::info!("updates: {line}");
        if let Some(file) = &file {
            append_rotating_log(file, line);
        }
    })
}

/// The updater for this platform: on macOS with the bundle it runs in, which it replaces.
fn updater(
    endpoint: Endpoint,
    staging: PathBuf,
    data_dir: Option<PathBuf>,
    tell: Box<dyn Fn(&UpdateStatus) + Send + Sync>,
) -> Updater {
    let log = journal(data_dir.clone());
    let net = Box::new(HttpFetch::new());
    let updater = Updater::new(VERSION, endpoint, staging, net, log, tell);
    if !cfg!(target_os = "macos") {
        return updater;
    }
    let (Ok(exe), Some(home)) = (std::env::current_exe(), home_dir()) else {
        return updater;
    };
    // Without a data folder the helper's lines go nowhere.
    let swap_log = data_dir.map_or_else(|| PathBuf::from("/dev/null"), |d| d.join(MAC_SWAP_LOG));
    updater.with_mac(MacTarget { exe, home, swap_log })
}

/// Builds the updater where this build has one, and starts its clock. `data_dir_arg`: the
/// `--data-dir` this run was started with, which a restart without an install keeps.
pub fn start(data_dir_arg: Option<PathBuf>, cx: &mut App) {
    let (endpoint, staging) = match plan() {
        Ok(plan) => plan,
        Err(why) => {
            let status = UpdateStatus::idle(VERSION, Some(why));
            cx.set_global(Updates { updater: None, status, relaunch: false });
            return;
        }
    };
    let (tx, rx) = async_channel::unbounded::<UpdateStatus>();
    let tell = move |s: &UpdateStatus| {
        let _ = tx.try_send(s.clone());
    };
    let data_dir = crate::config::data_dir(cx);
    let updater = Arc::new(updater(endpoint, staging, data_dir, Box::new(tell)));
    cx.set_global(Updates { status: updater.status(), updater: Some(updater), relaunch: false });
    cx.spawn(async move |cx| {
        while let Ok(status) = rx.recv().await {
            cx.update_global::<Updates, _>(|u, _| u.status = status);
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(INITIAL_DELAY).await;
        // Through the focus rule: the first window's focus has looked already, as a rule.
        cx.update(|cx| run(cx, Updater::check_on_focus)).await;
        loop {
            cx.background_executor().timer(BACKGROUND_POLL).await;
            cx.update(|cx| run(cx, Updater::check)).await;
        }
    })
    .detach();
    // The install runs in the returned future: gpui polls those after every quit hook (the
    // session's save among them) and after the windows and their panes are gone.
    cx.on_app_quit(move |cx| {
        let plan = at_quit(cx);
        let dir = data_dir_arg.clone();
        async move {
            match plan {
                Some(AtQuit::Install(updater, relaunch)) => {
                    install_now(&updater, relaunch, dir.as_deref())
                }
                Some(AtQuit::StartAgain) => start_again(dir.as_deref()),
                None => {}
            }
        }
    })
    .detach();
}

/// `--update-now`, for the update test (debug builds): one look and, for a newer release, its
/// install, without a window. 0 once the installer started.
#[cfg(debug_assertions)]
pub fn update_now(data_dir: Option<PathBuf>) -> i32 {
    let (endpoint, staging) = match plan() {
        Ok(plan) => plan,
        Err(why) => {
            eprintln!("no updater here: {why:?}");
            return 2;
        }
    };
    let tell = Box::new(|s: &UpdateStatus| eprintln!("update: {}", s.line()));
    let updater = updater(endpoint, staging, data_dir, tell);
    updater.check();
    match updater.install(false) {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("not installed: {failure:?}");
            1
        }
    }
}

/// Runs `call` on the updater on a thread of its own; without one it never runs.
fn run(cx: &mut App, call: impl FnOnce(&Updater) + Send + 'static) -> Task<Option<()>> {
    let updater = cx.try_global::<Updates>().and_then(|u| u.updater.clone());
    crate::account::off_thread(cx, "updates", updater.map(|u| move || call(&u)))
}

/// Settings' "Check now".
pub fn check_now(cx: &mut App) {
    run(cx, Updater::check).detach();
}

/// A window got the focus: look again, unless the last look is recent.
pub fn window_focused(cx: &mut App) {
    run(cx, Updater::check_on_focus).detach();
}

/// The user's "Restart & update": the quit that follows installs and starts the app again.
pub fn relaunch_after_quit(cx: &mut App) {
    if cx.has_global::<Updates>() {
        cx.global_mut::<Updates>().relaunch = true;
    }
}

/// Whether the quit under way starts the app again, for an update as a rule.
pub fn starts_again(cx: &App) -> bool {
    cx.try_global::<Updates>().is_some_and(|u| u.relaunch)
}

/// What a quit does for the updates.
enum AtQuit {
    /// The staged update installs; the installer starts the app again after "Restart & update".
    Install(Arc<Updater>, bool),
    /// "Restart & update" with nothing staged any more: a look while it was asked found a newer
    /// release, so the status left Downloaded. The app starts again by itself.
    StartAgain,
}

fn at_quit(cx: &App) -> Option<AtQuit> {
    let u = cx.try_global::<Updates>()?;
    match u.updater.clone().filter(|up| up.is_downloaded()) {
        Some(updater) => Some(AtQuit::Install(updater, u.relaunch)),
        None => u.relaunch.then_some(AtQuit::StartAgain),
    }
}

/// The app is quitting: the staged update installs now. The installer waits for this process to
/// end and starts the app again only after "Restart & update"; when that install cannot start, the
/// app starts again by itself, so the user's restart never ends in no app at all.
fn install_now(updater: &Updater, relaunch: bool, data_dir_arg: Option<&Path>) {
    let Err(failure) = updater.install(relaunch) else { return };
    log::warn!("updates: not installed at quit: {failure:?}");
    if relaunch {
        start_again(data_dir_arg);
    }
}

/// The user asked for a restart that installs nothing: this app starts again by itself.
fn start_again(data_dir_arg: Option<&Path>) {
    let Ok(exe) = std::env::current_exe() else { return };
    match std::process::Command::new(exe).args(restart_args(data_dir_arg)).spawn() {
        Ok(_) => log::info!("updates: started again without the update"),
        Err(e) => log::warn!("updates: could not start again: {e}"),
    }
}

/// What the app starts again with: `--relaunched`, as this process still holds the data folder's
/// instance lock, and the `--data-dir` this run had, so a run on a throwaway folder stays there.
fn restart_args(data_dir_arg: Option<&Path>) -> Vec<OsString> {
    let mut args = vec![OsString::from("--relaunched")];
    if let Some(dir) = data_dir_arg {
        args.extend([OsString::from("--data-dir"), dir.as_os_str().to_owned()]);
    }
    args
}

/// An update staged as far as the views can tell, with no updater behind it.
#[cfg(test)]
pub(crate) fn staged_for_test(cx: &mut App, version: &str) {
    phase_for_test(cx, trunkr_update::status::Phase::Downloaded, version);
}

/// The same for version `version` in another phase.
#[cfg(test)]
pub(crate) fn phase_for_test(cx: &mut App, phase: trunkr_update::status::Phase, version: &str) {
    let idle = UpdateStatus::idle(VERSION, None);
    let status = UpdateStatus { phase, new_version: Some(version.to_owned()), ..idle };
    cx.set_global(Updates { updater: None, status, relaunch: false });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Restart & update" after the status left Downloaded (a newer release found meanwhile):
    /// nothing installs, and the app still starts again (#414). An ordinary quit does nothing.
    #[gpui::test]
    fn a_restart_with_nothing_left_to_install_still_starts_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            staged_for_test(cx, "0.62.0");
            assert!(at_quit(cx).is_none());
            relaunch_after_quit(cx);
            assert!(matches!(at_quit(cx), Some(AtQuit::StartAgain)), "no app after the restart");
        });
    }

    /// A run on a folder of its own starts again on that folder, not on the user's (#414).
    #[test]
    fn the_restart_keeps_the_data_folder_it_was_started_with() {
        let os = |args: &[&str]| args.iter().map(|a| OsString::from(*a)).collect::<Vec<_>>();
        assert_eq!(restart_args(None), os(&["--relaunched"]));
        let dir = Path::new("throwaway");
        assert_eq!(restart_args(Some(dir)), os(&["--relaunched", "--data-dir", "throwaway"]));
    }
}
