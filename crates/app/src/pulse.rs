//! Pulse in the app: its settings from the config, and the self-heal of the hook and the login
//! accounts' folders. What a window shows of the statuses is `workspace::pulse`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::Value;
use trunkr_askpass::service::{HELPER, app_helper};
use trunkr_config::atomic::sweep_orphan_tmps;
use trunkr_config::paths::{
    config_dir, home_dir, home_name, local_data_dir, replaced_home, trunkr_home,
};
use trunkr_config::repair::Config;
use trunkr_core::names;
use trunkr_pulse::accounts::{exclude_home_instructions, profile_dir};
use trunkr_pulse::hooks::{self, Failure, Program};

/// One change of the hook at a time (the switch and the self-heal rewrite the same files), and
/// the state the switch's last click that ran put in place: a failed click goes back to it.
static HOOK: Mutex<Option<bool>> = Mutex::new(None);

/// The hook's program did not run here when it was last put in place.
static NO_START: AtomicBool = AtomicBool::new(false);

/// Whether Claude Code cannot say what it does, as the hook's program does not run here (a policy, a
/// virus scanner). Its reason is in the log.
pub fn hook_fails() -> bool {
    NO_START.load(Ordering::SeqCst)
}

/// Lets `put` place the hook, whose program is the app's helper. One that does not run here is no error:
/// the other agents' status needs none, and Settings says what is missing ([`hook_fails`]).
fn place(put: impl FnOnce(&Program) -> Result<(), Failure>) -> io::Result<()> {
    // Without one beside the app the hook from before goes on.
    let helper = app_helper().unwrap_or_else(|| HELPER.into());
    // A test's binary is one folder below what the workspace's build put there.
    #[cfg(test)]
    let helper = std::env::current_exe()?.parent().unwrap().with_file_name(helper);
    let put = put(&Program { helper: &helper, runs: &trunkr_askpass::pulse::runs });
    NO_START.store(matches!(put, Err(Failure::Program(_))), Ordering::SeqCst);
    match put {
        Err(e @ Failure::Settings(_)) => Err(io::Error::other(e.to_string())),
        put => {
            let _ = put.inspect_err(|e| log::warn!("pulse: no status from Claude Code: {e}"));
            Ok(())
        }
    }
}

/// The Pulse switch's latest click.
static LATEST: AtomicU64 = AtomicU64::new(0);

/// `settings.pulse`: as the app started with it, then as Settings changes it.
#[derive(Clone, Default)]
pub struct PulseSettings(pub Value);

impl gpui::Global for PulseSettings {}

impl PulseSettings {
    pub fn from_config(config: &Config) -> PulseSettings {
        let pulse = config.get("settings").and_then(|s| s.get("pulse"));
        PulseSettings(pulse.cloned().unwrap_or(Value::Null))
    }

    /// With Pulse off the hook is not installed, so a pane drops every Pulse line: only a program
    /// forging one could have written it (#468).
    pub fn enabled(&self) -> bool {
        self.0["enabled"] == true
    }
}

/// Whether the app runs with Pulse on.
pub fn enabled(cx: &gpui::App) -> bool {
    cx.try_global::<PulseSettings>().is_some_and(PulseSettings::enabled)
}

/// What the login accounts' folders need, at the start and when an account comes (Settings, a
/// sync), on a thread of its own: `~/.claude`'s instructions kept out of them, and under an enabled
/// Pulse the hook and its registration in them and in Claude Code's folder. The former app's
/// registration goes out of the accounts' folders once those are this app's, and out of Claude
/// Code's own once that app is gone. Best effort; nothing here may hold up or stop the start.
pub fn heal_profiles(config: &Config) -> Option<std::thread::JoinHandle<()>> {
    let pulse = PulseSettings::from_config(config).enabled();
    let ((main, profiles), home) = claude_dirs(config).zip(home_dir())?;
    // The folder with the former name is still in use where it could not move: that app's too.
    let theirs = home_name() == names::OLD_HOME_DIR;
    let spawned = std::thread::Builder::new().name("account-folders".into()).spawn(move || {
        let _one = HOOK.lock().unwrap_or_else(|e| e.into_inner());
        let former = former_app_here().then_some(Former { accounts: theirs });
        heal(pulse, former, &main, &profiles, &home);
        #[cfg(unix)]
        {
            tighten(&profiles);
            if let Some(dir) = trunkr_home() {
                tighten_home(&dir);
            }
        }
    });
    spawned
        .inspect_err(|e| log::warn!("pulse: the account folders' self-heal did not start: {e}"))
        .ok()
}

/// The app under its former name, still in use beside this one.
#[derive(Clone, Copy)]
struct Former {
    /// The accounts' folders are its own as well: they did not move yet.
    accounts: bool,
}

fn heal(pulse: bool, former: Option<Former>, main: &Path, profiles: &[PathBuf], home: &Path) {
    // First, as an agent may start in one of them any moment: the hook's program is tried out below,
    // which a virus scanner can make long.
    for dir in profiles {
        // What a start that ended in the middle of a write left there.
        sweep_orphan_tmps(&dir.join("settings.json"));
        if let Err(e) = exclude_home_instructions(dir, main, home) {
            log::warn!("pulse: ~/.claude's instructions reach an account: {e}");
        }
    }
    if pulse && let Err(e) = place(|program| hooks::refresh(main, profiles, program)) {
        log::warn!("pulse: the hook was not registered: {e}");
    }
    if former.is_none_or(|former| !former.accounts) {
        hooks::retire_former(profiles);
    }
    if former.is_none() {
        hooks::retire_former([main]);
    }
}

/// Whether the app under its former name is still in use beside this one, so its hook has to stay
/// registered in Claude Code's folder, and its updater's folder where it is: its data folder is
/// there (a start of it makes one), or its program where its installer puts it. What cannot be
/// looked at counts as there.
pub fn former_app_here() -> bool {
    let program = |dir: PathBuf| match () {
        () if cfg!(windows) => dir.join(names::OLD_APP).join(format!("{}.exe", names::OLD_APP)),
        () if cfg!(target_os = "macos") => dir.join(format!("{}.app", names::OLD_APP)),
        () => dir.join(names::OLD_APP_BINARY),
    };
    let own = match () {
        () if cfg!(windows) => local_data_dir().map(|dir| dir.join("Programs")),
        () if cfg!(target_os = "macos") => home_dir().map(|dir| dir.join("Applications")),
        () => None,
    };
    let everyones = match () {
        // A run with a home folder of its own is about that one alone.
        () if replaced_home().is_some() => None,
        () if cfg!(windows) => std::env::var_os("ProgramFiles").map(PathBuf::from),
        () if cfg!(target_os = "macos") => Some(PathBuf::from("/Applications")),
        () => Some(PathBuf::from("/usr/bin")),
    };
    let data = config_dir().map(|dir| dir.join(names::OLD_DATA_DIR));
    let places = data.into_iter().chain(own.map(program)).chain(everyones.map(program));
    places.into_iter().any(|place| place.try_exists().unwrap_or(true))
}

/// A failed click of the Pulse switch, and the state the switch goes back to.
pub struct Failed {
    click: u64,
    pub back_to: bool,
}

impl Failed {
    /// Whether no click came since: a newer one answers for itself.
    pub fn is_latest(&self) -> bool {
        LATEST.load(Ordering::SeqCst) == self.click
    }
}

/// Settings' Pulse switch: the hook goes into Claude Code's folder and every login account's, or
/// comes out of them and every account folder on disk again (`hooks::disable`), on a background
/// thread. Only the latest click runs, so a fast on/off cannot leave the hook registered with Pulse
/// off.
pub fn set_hook(config: &Config, on: bool, cx: &gpui::App) -> gpui::Task<Result<(), Failed>> {
    let click = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    let (Some((main, profiles)), Some(home)) = (claude_dirs(config), trunkr_home()) else {
        return gpui::Task::ready(Ok(()));
    };
    cx.background_executor().spawn(async move {
        run_click(click, on, || {
            let done = if on {
                place(|program| hooks::enable(&main, &profiles, program))
            } else {
                hooks::disable(&main, &profiles, &home.join("claude-profiles"))
            };
            #[cfg(unix)]
            tighten(&profiles);
            done
        })
    })
}

/// Runs switch click `click` (to `on`) unless a newer click came meanwhile, one at a time.
fn run_click(click: u64, on: bool, apply: impl FnOnce() -> io::Result<()>) -> Result<(), Failed> {
    let mut applied = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    if LATEST.load(Ordering::SeqCst) != click {
        return Ok(());
    }
    match apply() {
        Ok(()) => {
            *applied = Some(on);
            Ok(())
        }
        Err(e) => {
            log::error!("pulse: the hook could not be changed: {e}");
            // A skipped click never changed the hook: back to what the last one that ran left.
            Err(Failed { click, back_to: applied.unwrap_or(!on) })
        }
    }
}

/// The login accounts' folders private to this user again, which the self-heal may just have
/// created: 0700 on the folder, 0600 on its session file, where Claude Code keeps a token in clear.
/// Best effort; Windows keeps its ACLs.
#[cfg(unix)]
fn tighten(profiles: &[PathBuf]) {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;
    for dir in profiles {
        let _ = set_permissions(dir, Permissions::from_mode(0o700));
        let _ = set_permissions(dir.join(".credentials.json"), Permissions::from_mode(0o600));
    }
}

/// The app's folder in the home folder (`trunkr_home`, the prompt queues' and the accounts' root)
/// the user's alone again, where an earlier version made it with the umask's mode (#510). Never
/// made here: without a queue or an account nothing needs it.
#[cfg(unix)]
fn tighten_home(dir: &Path) {
    if dir.is_dir() {
        let _ = trunkr_config::paths::create_private_dir(dir);
    }
}

/// Claude Code's own folder: `CLAUDE_CONFIG_DIR`, unless that is one of Trunkr's account profiles
/// (of a pane this app was started in), else `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    home_dir().map(|_| crate::agents::system_homes().claude)
}

/// [`claude_dir`] and the folders of the login accounts (`loginProfileDirs`; an account with a
/// bad id is left out).
pub(crate) fn claude_dirs(config: &Config) -> Option<(PathBuf, Vec<PathBuf>)> {
    let home = trunkr_home()?;
    let main = claude_dir()?;
    let accounts = config.get("claudeAccounts").and_then(Value::as_array);
    let profiles = accounts
        .into_iter()
        .flatten()
        .filter(|a| a["kind"] == "login")
        .filter_map(|a| profile_dir(&home, a["id"].as_str()?))
        .collect();
    Some((main, profiles))
}

/// The Claude profiles whose memory `config` has here: System, in Claude Code's own folder, then
/// every Claude account. One list for the memory panel and for the notes' sync (#280).
pub(crate) fn memory_profiles(config: &Config) -> Vec<trunkr_pulse::memory::Profile> {
    let (Some(system), Some(home)) = (claude_dir(), trunkr_home()) else { return Vec::new() };
    let accounts = config.get("claudeAccounts").and_then(Value::as_array);
    trunkr_pulse::memory::memory_profiles(accounts.map_or(&[][..], Vec::as_slice), &system, &home)
}

#[cfg(test)]
mod tests {
    use super::{
        Failure, Former, LATEST, Ordering, PulseSettings, heal, hook_fails, place, run_click,
    };
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use trunkr_config::repair::Config;
    use trunkr_pulse::accounts::home_excludes;
    use trunkr_pulse::hooks::{MARKER, OLD_MARKER, hook_path, read_settings};

    fn config(v: Value) -> Config {
        v.as_object().cloned().unwrap()
    }

    /// Keeping `~/.claude`'s instructions out is the account's isolation, not a part of Pulse.
    #[test]
    fn an_account_folder_is_healed_with_pulse_on_and_off() {
        let dir = tempfile::tempdir().unwrap();
        let (main, account) = (dir.path().join("main"), dir.path().join("account"));
        let home = Path::new("/h");
        let excludes = || read_settings(&account).unwrap()["claudeMdExcludes"].clone();
        let hooked = || read_settings(&account).unwrap().get("hooks").is_some();

        let former = Some(Former { accounts: true });
        heal(false, former, &main, std::slice::from_ref(&account), home);
        assert_eq!(excludes(), json!(home_excludes(home, cfg!(windows))));
        assert!(!hooked(), "Pulse is off");
        assert!(!main.join(MARKER).exists());

        let refused = || std::io::Error::other("refused");
        assert!(place(|_| Err(Failure::Program(refused()))).is_ok() && hook_fails());
        assert!(place(|_| Err(Failure::Settings(refused()))).is_err() && !hook_fails());
        heal(true, former, &main, std::slice::from_ref(&account), home);
        assert!(hooked());
        assert!(hook_path(&main).is_file());
        assert!(!hook_fails(), "the helper of this build runs as the hook");
        assert_eq!(excludes(), json!(home_excludes(home, cfg!(windows))));
    }

    /// WHEN the former app is still here THEN its hook stays registered next to ours in Claude
    /// Code's folder, start after start; an account's folder loses it as soon as it is ours, as that
    /// app never looks there again and nobody would take it out after it went. Once that app is
    /// gone the next start takes it out of both, with Pulse off too, and leaves its file.
    #[test]
    fn the_former_apps_hook_goes_with_that_app() {
        let dir = tempfile::tempdir().unwrap();
        let (main, account) = (dir.path().join("main"), dir.path().join("account"));
        let accounts: &[PathBuf] = std::slice::from_ref(&account);
        for folder in [&main, &account] {
            let hook = folder.join(OLD_MARKER).join("hook.cjs");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            std::fs::write(&hook, "theirs").unwrap();
            let command = format!("node \"{}\" stop", hook.display());
            let group = json!({"hooks": [{"type": "command", "command": command}]});
            let settings = json!({"hooks": {"Stop": [group]}}).to_string();
            std::fs::write(folder.join("settings.json"), settings).unwrap();
        }
        let registered = |marker: &str| {
            [&main, &account]
                .map(|dir| read_settings(dir).unwrap()["hooks"].to_string().contains(marker))
        };
        // The folders did not move yet: the former app works in both.
        for _ in 0..2 {
            heal(true, Some(Former { accounts: true }), &main, accounts, Path::new("/h"));
            assert_eq!((registered(MARKER), registered(OLD_MARKER)), ([true; 2], [true; 2]));
        }
        for _ in 0..2 {
            heal(true, Some(Former { accounts: false }), &main, accounts, Path::new("/h"));
            assert_eq!((registered(MARKER), registered(OLD_MARKER)), ([true; 2], [true, false]));
        }
        heal(false, None, &main, accounts, Path::new("/h"));
        assert_eq!((registered(MARKER), registered(OLD_MARKER)), ([true; 2], [false; 2]));
        assert!(main.join(OLD_MARKER).join("hook.cjs").exists());
    }

    /// WHEN a start ended while it wrote an account's settings THEN the next one takes the half-made
    /// file away, which nothing else would, and leaves every other file there.
    #[test]
    fn what_a_killed_write_left_in_an_account_goes() {
        let dir = tempfile::tempdir().unwrap();
        let (main, account) = (dir.path().join("main"), dir.path().join("account"));
        std::fs::create_dir(&account).unwrap();
        let mine = std::process::id();
        for name in [&format!("settings.json.{mine}.1.tmp"), "settings.json.mine.tmp"] {
            std::fs::write(account.join(name), "{").unwrap();
        }
        heal(false, None, &main, std::slice::from_ref(&account), Path::new("/h"));
        let left = std::fs::read_dir(&account).unwrap().flatten();
        let mut left: Vec<_> = left.map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["settings.json", "settings.json.mine.tmp"]);
    }

    /// #510: the app's folder in the home folder, made wider, is narrowed at the start; a missing
    /// one is not made.
    #[cfg(unix)]
    #[test]
    fn the_trunkr_home_is_narrowed_never_made() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(trunkr_core::names::HOME_DIR);
        super::tighten_home(&home);
        assert!(!home.exists());
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::tighten_home(&home);
        let mode = std::fs::metadata(&home).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn the_settings_read_only_a_real_true() {
        let on = config(json!({"settings": {"pulse": {"enabled": true}}}));
        assert!(PulseSettings::from_config(&on).enabled());
        let text = config(json!({"settings": {"pulse": {"enabled": "yes"}}}));
        assert!(!PulseSettings::from_config(&text).enabled());
        assert!(!PulseSettings::from_config(&config(json!({}))).enabled());
    }

    /// A fast off, on, off: only the last click runs, and when it fails the switch goes back to
    /// what the last click that ran put in place (#168).
    #[test]
    fn only_the_latest_switch_click_runs() {
        let click = || LATEST.fetch_add(1, Ordering::SeqCst) + 1;
        let first = click();
        assert!(run_click(first, false, || Ok(())).is_ok());
        let (on, off) = (click(), click());
        assert!(run_click(on, true, || panic!("an older click ran")).is_ok());
        let broken = || Err(std::io::Error::other("settings.json does not parse"));
        let failed = run_click(off, false, broken).unwrap_err();
        // The skipped "on" never changed the hook: back to off, not to on.
        assert!(!failed.back_to);
        assert!(failed.is_latest());
        click();
        assert!(!failed.is_latest(), "a newer click answers for itself");
    }
}
