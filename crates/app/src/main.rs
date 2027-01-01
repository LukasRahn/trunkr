#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account;
mod account_card;
mod account_dialogs;
mod agent_files;
mod agent_sign_in;
mod agent_tools;
mod agents;
mod awake;
mod browser_pane;
mod chat_pane;
mod come_back;
mod config;
mod doc_head;
mod editor_dialogs;
mod file_lists;
mod files_panel;
mod find_bar;
mod finder;
mod flight;
mod folder_move;
mod found;
mod gallery;
mod git_panel;
mod global_key;
mod ground;
mod helpers;
mod holders;
mod icons;
mod launch;
mod library_items;
mod library_pictures;
mod list_keys;
mod mac_menu;
mod mcp_library;
mod mcp_sign_in;
mod page_files_out;
mod page_rows;
mod page_store;
mod page_tiles;
mod pane;
mod pane_start;
mod paste_confirm;
mod picker;
mod picture;
mod port_forward;
mod programs;
mod prompt_form;
mod prompt_list;
mod pulse;
mod recycle;
mod rename;
mod resume;
mod script;
mod secret_clipboard;
mod servers;
mod sftp;
mod shared_skills;
mod show_in_folder;
mod sound;
mod source_text;
mod ssh_ask;
mod ssh_exec;
mod sync;
mod sync_dialogs;
mod taskbar;
mod theme;
mod theme_files;
mod theme_gallery;
mod theme_history;
mod theme_sync;
mod theme_system;
mod theme_wave;
mod timing;
mod updates;
mod way_card;
mod window_chrome;
mod window_picture;
mod wizard;
mod workspace;

/// The windows' app id on Linux (Wayland `app_id`, X11 `WM_CLASS`): the name of the package's
/// desktop entry, so the dock shows its launcher's icon and groups every window under it. Not
/// set elsewhere: macOS ignores it, and Windows keeps its own identity for notifications.
pub(crate) fn linux_app_id() -> Option<String> {
    cfg!(target_os = "linux").then(|| "trunkr".into())
}

/// The app's id for the system: the bundle's on macOS, and on Windows the app user model id, under
/// which it shows notifications and groups windows; the installer's shortcuts carry the same one.
pub(crate) const APP_ID: &str = "dev.trunkr.app";

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyWindowHandle, App, Bounds, KeyBinding, KeyUpEvent, Keystroke, Modifiers,
    ModifiersChangedEvent, PlatformInput, TitlebarOptions, Window, WindowBounds, WindowOptions,
    prelude::*, px, size,
};
use trunkr_config::log::{BOOT_PAINT_DEADLINE_MS, BootPhase, log_panics};
use trunkr_config::paths;
use trunkr_config::repair::{Config, Platform};
use trunkr_config::store::Fallback;
use trunkr_core::browser_pane::needs_no_shell;
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::{
    PaneModifier, ResolvedBindings, default_pane_modifier, resolve_bindings,
};
use trunkr_core::layout::{self, PaneId, Tabs};
use trunkr_core::pasted_images;
use trunkr_core::session;
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_core::theme_file::Palette;
use trunkr_core::window_place::{self, Rect, Screen, WINDOW_MIN, WindowPlace};
use trunkr_discord::{
    discord_paths, presence_enabled, resolve_client_id, service, show_tokens, show_workspace,
};
use trunkr_pulse::state::AgentState;

use holders::chat::{Found, KeptChat};
use workspace::Workspace;
use workspace::come_back::{Later, in_the_way};
use workspace::start::{Starting, first_sizes};

/// Command-line options, for the measurements in `bench/`.
#[derive(Default)]
struct Options {
    /// `--panes N`: open the first tab with N panes in an even grid.
    panes: usize,
    /// `--panes` was given: a fresh grid, not the saved session.
    panes_given: bool,
    /// `--run "<command>"`: the run-on-open command of every pane, in place of the setting's.
    run: Option<String>,
    /// `--shell <kind>`: the panes opened at start pick this shell (`cmd`, `wsl`, ...) as their
    /// own, as a pane whose shell was picked: a split passes it on, a new tab takes the setting.
    shell: Option<ShellKind>,
    /// `--timing <file>`: append startup timings to this file.
    timing: Option<PathBuf>,
    /// `--actions "workspace::SplitRight,workspace::NewTab"`: dispatched one after the other,
    /// 400 ms apart, as if their keys had been pressed. Checks splits, tabs and focus in the real
    /// window without sending keystrokes to the desktop (they would reach whatever is in front).
    /// An action with data takes it as JSON after `=`; commas inside it do not split the list:
    /// `workspace::SetTheme={"id":"light"}` (from Windows PowerShell 5.1, which drops bare
    /// quotes from a native command's arguments: `'workspace::SetTheme={\"id\":\"light\"}'`).
    actions: Vec<String>,
    /// `--data-dir <folder>`: the config from (and saved to) this folder instead of the user's: for
    /// checks that change settings. In a debug build its home folder is this folder's `home` too
    /// (`trunkr_config::paths::choose_home`).
    data_dir: Option<PathBuf>,
    /// `--real-home` (debug builds): a run with `--data-dir` that works in the user's home folder
    /// all the same.
    #[cfg(debug_assertions)]
    real_home: bool,
    /// `--gallery`: a window with every UI building block instead of the terminals.
    gallery: bool,
    /// `--keys "a,b,tab,ctrl-c"`: typed into OUR window after `--actions`, 150 ms apart, through
    /// gpui's own key dispatch (`Window::dispatch_keystroke`). Nothing goes through the OS, so no
    /// other window can receive them. `mods:alt` (`mods:ctrl+shift`, `mods:` for none) changes
    /// the held modifiers alone, as pressing or letting go of them does; `wait:500` pauses.
    keys: Vec<String>,
    /// `--script <file>` (#1005, `script`): one scenario of plain steps (`trunkr_core::scenario`)
    /// on the first window, then the app ends with its result. In place of `--actions`/`--keys`.
    script: Option<PathBuf>,
    /// `--script-out <folder>`: where a script's lines and pictures go (default `script-out`).
    script_out: Option<PathBuf>,
    /// `--window-size 600x400`: the first window's size instead of 1280x800.
    window_size: Option<(f32, f32)>,
    /// `--update-now` (debug builds): the update test's one look and install, no window
    /// (`updates::update_now`).
    #[cfg(debug_assertions)]
    update_now: bool,
    /// `--own-session` (debug builds): a run with `--run` or `--script` that is still the user's
    /// own, as a plain start is: it claims the data folder, keeps its terminals in holders and
    /// saves its session. The update test's run of N (#1009), whose terminal must outlive the
    /// update.
    #[cfg(debug_assertions)]
    own_session: bool,
    /// `--delete-user-data`: deletes this user's Trunkr data and ends, no window
    /// (`delete_user_data`): what Windows' uninstaller runs once the user said yes (#363).
    delete_user_data: bool,
    /// `--end-kept-terminals`: ends this user's kept terminals and takes Trunkr's servers out of
    /// other agents' files, no window (`end_kept_terminals`): what an uninstall that keeps the data
    /// runs.
    end_kept_terminals: bool,
    /// `--relaunched`: started by a quitting instance (an update's restart), so it waits for that
    /// one to end instead of handing over to it.
    relaunched: bool,
}

/// `"a,b"` → `["a", "b"]`; a comma inside an action's JSON data (`{…}`, `[…]`, a string) does
/// not split.
fn list(arg: Option<String>) -> Vec<String> {
    let Some(arg) = arg else { return Vec::new() };
    let mut items = Vec::new();
    let mut item = String::new();
    let (mut depth, mut in_string, mut escaped) = (0, false, false);
    for c in arg.chars() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else {
            match c {
                '"' => in_string = true,
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                ',' if depth <= 0 => {
                    items.push(std::mem::take(&mut item).trim().to_owned());
                    continue;
                }
                _ => {}
            }
        }
        item.push(c);
    }
    items.push(item.trim().to_owned());
    items
}

fn options() -> Options {
    parse_options(std::env::args().skip(1).collect()).unwrap_or_else(|why| {
        eprintln!("{why}");
        std::process::exit(2);
    })
}

/// The command line, or why the start must end.
fn parse_options(all: Vec<String>) -> Result<Options, &'static str> {
    // A run that names a data folder never falls back to the real one (#392): PowerShell drops an
    // unset `$d`, and a flag that lost its value that way swallows `--data-dir` itself.
    let wants_dir = all.iter().any(|a| a.starts_with("--data-dir"));
    let mut options = Options { panes: 1, ..Options::default() };
    let mut args = all.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--panes" => {
                options.panes_given = true;
                options.panes = args.next().and_then(|n| n.parse().ok()).unwrap_or(1).clamp(1, 64)
            }
            "--run" => options.run = args.next(),
            "--shell" => {
                let kind = args.next();
                options.shell = kind.as_deref().and_then(ShellKind::parse);
                if options.shell.is_none() {
                    log::warn!("--shell: unknown shell {kind:?}");
                }
            }
            "--timing" => options.timing = args.next().map(PathBuf::from),
            "--data-dir" => {
                let folder = args.next().filter(|a| !a.trim().is_empty() && !a.starts_with("--"));
                options.data_dir = folder.map(PathBuf::from);
            }
            "--actions" => options.actions = list(args.next()),
            "--keys" => options.keys = list(args.next()),
            "--script" | "--script-out" => {
                let value = args.next().filter(|a| !a.trim().is_empty() && !a.starts_with("--"));
                let Some(value) = value.map(PathBuf::from) else {
                    return Err("--script and --script-out need a file or folder");
                };
                match arg.as_str() {
                    "--script" => options.script = Some(value),
                    _ => options.script_out = Some(value),
                }
            }
            "--gallery" => options.gallery = true,
            "--relaunched" => options.relaunched = true,
            "--delete-user-data" => options.delete_user_data = true,
            "--end-kept-terminals" => options.end_kept_terminals = true,
            #[cfg(debug_assertions)]
            "--real-home" => options.real_home = true,
            #[cfg(debug_assertions)]
            "--update-now" => options.update_now = true,
            #[cfg(debug_assertions)]
            "--own-session" => options.own_session = true,
            "--window-size" => {
                options.window_size = args.next().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
            }
            _ => {}
        }
    }
    if wants_dir && options.data_dir.is_none() {
        return Err("--data-dir needs a folder");
    }
    Ok(options)
}

/// The home folder this run works in, before anything looks for it
/// (`trunkr_config::paths::choose_home`): one that is not the user's goes into this process's
/// environment too, for every program it starts and for what the system finds by `HOME` (macOS:
/// the Keychain's search list).
fn choose_home(options: &Options) {
    #[cfg(debug_assertions)]
    let real_home = options.real_home;
    #[cfg(not(debug_assertions))]
    let real_home = false;
    paths::choose_home(options.data_dir.as_deref(), real_home);
    for (key, value) in paths::home_env() {
        // SAFETY: `main` calls this first, while this process has no other thread.
        match value {
            Some(value) => unsafe { std::env::set_var(key, value) },
            None => unsafe { std::env::remove_var(key) },
        }
    }
}

/// Whether this run is the user's session: a measurement or a scripted test runs on panes of its
/// own, unless a debug build's `--own-session` says otherwise.
fn own_session(options: &Options) -> bool {
    #[cfg(debug_assertions)]
    if options.own_session {
        return true;
    }
    !(options.panes_given
        || options.shell.is_some()
        || options.run.is_some()
        || !options.actions.is_empty()
        || !options.keys.is_empty()
        || options.script.is_some()
        || options.timing.is_some())
}

/// What a chord's action does and where its key binds; `None` for Bring to front, which the
/// system holds (`global_key`).
fn key_action(
    a: trunkr_core::keybindings::Action,
) -> Option<(Box<dyn gpui::Action>, &'static str)> {
    use pane::{Copy, Find, Paste};
    use trunkr_core::keybindings::Action as A;
    use workspace::*;
    let (ws, term) = ("Workspace", "Terminal");
    Some(match a {
        A::NewTab => (Box::new(NewTab), ws),
        A::JustStart => (Box::new(projects::JustStart::default()), ws),
        A::CloseTab => (Box::new(CloseTab), ws),
        A::Home => (Box::new(OpenHome), ws),
        A::Launcher => (Box::new(OpenPicker::default()), ws),
        A::Prompts => (Box::new(OpenPrompts), ws),
        A::Pages => (Box::new(AllPages::default()), ws),
        A::Sidebar => (Box::new(ToggleSidebar), ws),
        A::Settings => (Box::new(OpenSettings), ws),
        A::Find => (Box::new(Find), term),
        A::SearchFiles => (Box::new(found::SearchFiles::default()), ws),
        A::NextSession => (Box::new(NextTab), ws),
        A::PrevSession => (Box::new(PrevTab), ws),
        A::NextPane => (Box::new(NextPane), ws),
        A::PrevPane => (Box::new(PrevPane), ws),
        A::ProjectList => (Box::new(GoToProjects), ws),
        A::PanelKeys => (Box::new(GoToPanel), ws),
        A::Messages => (Box::new(OpenMessages), ws),
        A::NewWorktree => (Box::new(NewWorktree), ws),
        A::NextWorktree => (Box::new(NextWorktree), ws),
        A::PrevWorktree => (Box::new(PrevWorktree), ws),
        A::NextWaiting => (Box::new(NextWaiting), ws),
        A::Overview => (Box::new(workspace::ShowOverview), ws),
        A::Copy => (Box::new(Copy), term),
        A::Paste => (Box::new(Paste), term),
        A::BringToFront => return None,
        A::SplitRow => (Box::new(SplitRight), ws),
        A::SplitCol => (Box::new(SplitDown), ws),
        A::ClosePane => (Box::new(ClosePane), ws),
        A::FocusLeft => (Box::new(FocusLeft), ws),
        A::FocusRight => (Box::new(FocusRight), ws),
        A::FocusUp => (Box::new(FocusUp), ws),
        A::FocusDown => (Box::new(FocusDown), ws),
        A::SwapLeft => (Box::new(SwapLeft), ws),
        A::SwapRight => (Box::new(SwapRight), ws),
        A::SwapUp => (Box::new(SwapUp), ws),
        A::SwapDown => (Box::new(SwapDown), ws),
        A::Maximize => (Box::new(ToggleMaximize), ws),
        A::Even => (Box::new(EvenPanes), ws),
        A::ReopenTab => (Box::new(ReopenTab), ws),
        A::FlipSplit => (Box::new(FlipSplit), ws),
        A::SidePanel => (Box::new(ToggleSidePanel), ws),
    })
}

/// The chords as the user has them: `settings.keybindings` over the defaults for
/// `settings.paneModifier`, plus the ones no setting moves
/// ([`trunkr_core::keybindings::fixed_chords`]; the way back is `workspace::apply`'s) and the menu
/// key. `secondary` is Cmd on macOS and Ctrl elsewhere.
fn key_bindings(config: Option<&Config>) -> Vec<KeyBinding> {
    use pane::{Copy, Paste};
    use trunkr_core::keybindings::{Action as A, Fixed};
    use workspace::{NextTab, OpenPaneMenu, PrevTab};
    let ws = Some("Workspace");
    let term = Some("Terminal");
    let mac = cfg!(target_os = "macos");
    let bindings = resolved_bindings(config);
    let mut keys = vec![
        KeyBinding::new("menu", OpenPaneMenu, ws),
        // Paste into Home's search: Ctrl+V, and the terminal's Ctrl+Shift+V.
        KeyBinding::new("secondary-v", trunkr_ui::text_input_actions::Paste, Some("Home")),
        KeyBinding::new("ctrl-shift-v", trunkr_ui::text_input_actions::Paste, Some("Home")),
    ];
    for (chord, does) in trunkr_core::keybindings::fixed_chords(mac) {
        let Some(k) = trunkr_core::keybindings::keystroke_of(chord, cfg!(windows)) else {
            continue;
        };
        keys.extend(match does {
            Fixed::PrevTab => Some(KeyBinding::new(&k, PrevTab, ws)),
            Fixed::NextTab => Some(KeyBinding::new(&k, NextTab, ws)),
            Fixed::PaneMenu => Some(KeyBinding::new(&k, OpenPaneMenu, ws)),
            Fixed::Copy => Some(KeyBinding::new(&k, Copy, term)),
            Fixed::WayBack => None,
        });
    }
    if mac {
        // The Edit menu's copy and paste on macOS, which no chord setting moves (#869).
        keys.push(KeyBinding::new("cmd-c", Copy, term));
        keys.push(KeyBinding::new("cmd-v", Paste, term));
    } else {
        // Shift+Insert pastes, as Ctrl+Insert copies and as in a text field; on Linux too, with the
        // clipboard (not the primary selection xterm's Shift+Insert pastes).
        keys.push(KeyBinding::new("shift-insert", Paste, term));
        // Ctrl+V pastes too, as dictation apps send it (#1204), unless the user gave it an action:
        // gpui would prefer this deeper Terminal binding over a Workspace one.
        if bindings.action("Ctrl+V").is_none() {
            keys.push(KeyBinding::new("ctrl-v", Paste, term));
        }
        // The key a closed tab comes back with elsewhere, beside the one Settings lists.
        if bindings.action("Ctrl+Shift+T").is_none() {
            keys.push(KeyBinding::new("ctrl-shift-t", workspace::ReopenTab, ws));
        }
    }
    for number in 1..=trunkr_core::keybindings::TAB_NUMBERS {
        let chord = trunkr_core::keybindings::tab_number_chord(mac, number);
        // One the user has for an action stays that action's.
        let free = bindings.action(&chord).is_none();
        let k = trunkr_core::keybindings::keystroke_of(&chord, cfg!(windows)).filter(|_| free);
        keys.extend(k.map(|k| KeyBinding::new(&k, workspace::ShowTabNumber { number }, ws)));
    }
    for def in &trunkr_core::keybindings::ACTIONS {
        let Some(k) = stroke_of(&bindings, def.action) else { continue };
        let Some((action, context)) = key_action(def.action) else { continue };
        let context = gpui::KeyBindingContextPredicate::parse(context).ok().map(Into::into);
        match KeyBinding::load(&k, action, context, false, None, &gpui::DummyKeyboardMapper) {
            Ok(binding) => keys.push(binding),
            Err(e) => log::error!("{}: {k}: {e}", def.id),
        }
        let k = k.as_str();
        if def.action == A::Find {
            // The same chord finds in the open file while the Files editor has the keys.
            keys.push(KeyBinding::new(k, files_panel::doc::FindInFile, Some("FileDoc")));
            // The same in a diff, in a check's log, and in the bar over them; the history filters.
            for context in ["GitDiff", "GitLog", "DocFind", "GitHistory"] {
                keys.push(KeyBinding::new(k, finder::Find, Some(context)));
            }
        }
        if def.action == A::Paste {
            // In the find bar the chord pastes into its field, not into the shell under it.
            let field = Some("Terminal > UiTextField");
            keys.push(KeyBinding::new(k, trunkr_ui::text_input_actions::Paste, field));
        }
    }
    keys
}

/// `settings.paneModifier`, or this system's own.
fn pane_modifier(config: Option<&Config>) -> PaneModifier {
    let settings = config.and_then(|c| c.get("settings"));
    let pane = settings.and_then(|s| s.get("paneModifier")).and_then(|v| v.as_str());
    let pane = pane.and_then(PaneModifier::from_config);
    pane.unwrap_or(default_pane_modifier(cfg!(target_os = "macos")))
}

/// The chords in force: `settings.keybindings` over the defaults for `settings.paneModifier`.
pub(crate) fn resolved_bindings(config: Option<&Config>) -> ResolvedBindings {
    let mac = cfg!(target_os = "macos");
    let settings = config.and_then(|c| c.get("settings"));
    let pane = pane_modifier(config);
    let global_keys = crate::global_key::SUPPORTED;
    resolve_bindings(mac, global_keys, pane, settings.and_then(|s| s.get("keybindings")))
}

/// The keystroke of `action`'s chord, if it has one. gpui on Windows folds Shift into a digit's or
/// punctuation key's character (see `keystroke_of`).
fn stroke_of(
    bindings: &ResolvedBindings,
    action: trunkr_core::keybindings::Action,
) -> Option<String> {
    let chord = bindings.chord(action)?;
    trunkr_core::keybindings::keystroke_of(chord, cfg!(windows))
}

/// The terminals' font the settings name.
fn term_font_of(config: &trunkr_config::repair::Config) -> Option<&str> {
    trunkr_core::terminal_look::font(config.get("settings"))
}

/// Every key binding of the app, from scratch: the UI kit's, the views', and the chords. Again
/// whenever Settings changes a chord or the pane modifier.
fn bind_all_keys(cx: &mut App) {
    use trunkr_core::keybindings::Action;
    cx.clear_key_bindings();
    trunkr_ui::init(cx);
    let config = cx.try_global::<config::AppConfig>().map(|c| &c.0.config);
    let chords = key_bindings(config);
    // The picker and Settings close on the chord that opens them, wherever it was moved.
    let resolved = resolved_bindings(config);
    let picker = picker::bindings(stroke_of(&resolved, Action::Launcher).as_deref());
    let prompts = prompt_list::bindings(stroke_of(&resolved, Action::Prompts).as_deref());
    let settings = workspace::settings_bindings(stroke_of(&resolved, Action::Settings).as_deref());
    let panes = pane_modifier(config);
    cx.bind_keys(chords);
    cx.bind_keys(picker);
    cx.bind_keys(prompts);
    cx.bind_keys(wizard::bindings());
    cx.bind_keys(files_panel::bindings());
    cx.bind_keys(git_panel::bindings());
    cx.bind_keys(finder::bindings());
    cx.bind_keys(chat_pane::bindings());
    cx.bind_keys(sftp::column_bindings());
    cx.bind_keys(sftp::editor_bindings());
    cx.bind_keys(workspace::memory_bindings());
    cx.bind_keys(workspace::project_bindings());
    cx.bind_keys(settings);
    // The chords that work from any pane, a browser pane's page with the keyboard included.
    let actions = trunkr_core::keybindings::ACTIONS.iter().map(|def| def.action);
    let anywhere = actions.filter(|a| key_action(*a).is_some_and(|(_, at)| at == "Workspace"));
    let way_back = trunkr_core::keybindings::way_back_chord(cfg!(target_os = "macos"));
    let kept = anywhere.filter_map(|a| resolved.chord(a));
    let kept = kept.chain(["Ctrl+PageUp", "Ctrl+PageDown", way_back]);
    browser_pane::bind_keys(kept, panes, cx);
    if cfg!(target_os = "macos") {
        cx.bind_keys(mac_menu::keys());
        // After every binding: the menu reads its shortcuts from the keymap.
        cx.set_menus(mac_menu::menus());
    }
    global_key::apply(cx);
}

/// The connection to the local Discord client; the workspace hands it the counts.
struct Discord(service::Handle);

impl gpui::Global for Discord {}

/// When the app started, for Discord's elapsed time: presence switched on later still counts
/// from the launch. Set first thing in `main`.
static STARTED: std::sync::OnceLock<SystemTime> = std::sync::OnceLock::new();

/// Discord Rich Presence, unless `settings.discordPresence` is off: a thread of its own shows the
/// counts in the user's Discord ([`trunkr_discord`]).
fn start_discord(config: &Config) -> Option<Discord> {
    if !presence_enabled(config) {
        return None;
    }
    let env = |key: &str| std::env::var(key).ok();
    let started = STARTED.get_or_init(SystemTime::now);
    let since_epoch = started.duration_since(UNIX_EPOCH).unwrap_or_default();
    // A release build is the shipped one: it always shows itself as Trunkr, to the real Discord.
    let packaged = !cfg!(debug_assertions);
    let setup = service::Setup {
        client_id: resolve_client_id(packaged, env),
        paths: discord_paths(packaged, Platform::current(), env),
        started_at: since_epoch.as_millis() as u64,
        pid: std::process::id(),
        show_workspace: show_workspace(config),
        show_tokens: show_tokens(config),
    };
    // What the transcripts held at the last read, for the next (#863).
    let files = std::sync::Mutex::new(trunkr_pulse::usage::Transcripts::default());
    let read = move |abort: &std::sync::atomic::AtomicBool| read_tokens(abort, &files);
    Some(Discord(service::spawn(setup, std::sync::Arc::new(read))?))
}

/// `--delete-user-data` (#363): this user's data folder, the updater's folder, the Trunkr home and
/// the Pulse hook, under the app's former name too (`trunkr_pulse::uninstall`), and what Trunkr put
/// among the other agents' files. `--data-dir` does not move it. Exit code 0 when all of it is gone,
/// 1 when something stayed, 2 when nothing was deleted (the app runs, or a place is not ours). On
/// Windows a release build has no console: the uninstaller reads the exit code.
fn delete_user_data() -> i32 {
    use trunkr_pulse::uninstall::{Refused, Targets};
    let (data_dirs, homes) = rename::user_folders();
    let targets = Targets {
        data_dirs,
        updater_dirs: updates::updater_dirs(),
        homes,
        claude_dir: pulse::claude_dir(),
        predecessor_dir: paths::predecessor_dir(),
        before: Some(before_delete),
    };
    match trunkr_pulse::uninstall::delete_user_data(&targets) {
        Ok(report) => {
            agent_files::leave();
            for path in &report.deleted {
                println!("deleted {}", path.display());
            }
            for (path, why) in &report.failed {
                eprintln!("not deleted {}: {why}", path.display());
            }
            i32::from(!report.failed.is_empty())
        }
        Err(Refused::Running) => {
            eprintln!("Trunkr is running: quit it first. Nothing was deleted.");
            2
        }
        Err(Refused::NotOurs(path)) => {
            eprintln!("{} is not Trunkr's. Nothing was deleted.", path.display());
            2
        }
    }
}

/// The data folder `dir` is about to be deleted.
fn before_delete(dir: &std::path::Path) {
    // Kept terminals end first: on Windows their copies in the data folder are in use.
    holders::end_for_uninstall(dir);
    if let Some(home) = paths::home_dir() {
        shared_skills::leave(dir, &home);
    }
}

/// `--end-kept-terminals`, at an uninstall that keeps the data: the terminals that run on without
/// the app end, as at [`delete_user_data`], and the other agents' files no longer name a program of
/// Trunkr's. After an uninstall nothing would show the first, nor the agents that work in them, and
/// the agents would try to start the second. Nothing is deleted. Exit code 0, or 2 where the app
/// runs: they are its own then.
fn end_kept_terminals() -> i32 {
    let mut code = 0;
    for dir in rename::user_folders().0 {
        if trunkr_config::instance::is_held(&dir) {
            eprintln!("Trunkr is running: quit it first. Its agents and terminals run on.");
            code = 2;
        } else {
            holders::end_for_uninstall(&dir);
        }
    }
    if code == 0 {
        agent_files::leave();
    }
    code
}

/// The 30-day token total for "Show tokens", on the reader's own thread: Claude Code's folder and
/// every account folder, the folders as they are at each read; a transcript as `files` holds it
/// while it is unchanged.
fn read_tokens(
    abort: &std::sync::atomic::AtomicBool,
    files: &std::sync::Mutex<trunkr_pulse::usage::Transcripts>,
) -> Option<f64> {
    let profiles = paths::trunkr_home()?.join("claude-profiles");
    let roots = trunkr_pulse::usage::usage_roots(pulse::claude_dir()?, &profiles);
    let mut files = files.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    trunkr_pulse::usage::month_tokens_now(&roots, abort, &mut files)
}

fn main() {
    STARTED.get_or_init(SystemTime::now);
    // Before the options: a bad one is logged.
    env_logger::init();
    let options = options();
    choose_home(&options);
    if options.delete_user_data {
        std::process::exit(delete_user_data());
    }
    if options.end_kept_terminals {
        std::process::exit(end_kept_terminals());
    }
    // A script that does not read ends the start before anything opens.
    let script = options.script.as_deref().map(|file| {
        let out = options.script_out.clone().unwrap_or_else(|| PathBuf::from("script-out"));
        script::load(file, &out)
    });
    #[cfg(debug_assertions)]
    if options.update_now {
        let data_dir = options.data_dir.clone().or_else(rename::data_dir_in_use);
        std::process::exit(updates::update_now(data_dir));
    }
    // A measurement or a scripted test runs on panes of its own, and they are not the user's
    // session: it neither comes back for them nor is saved over by them.
    let own_session = own_session(&options);
    // Without a display gpui runs on with no window and no word, which looks like a hang. Said
    // before a folder of the app's moves: what a start says of that shows in its window.
    #[cfg(target_os = "linux")]
    if gpui::guess_compositor() == "Headless" {
        eprintln!("Trunkr needs a display (X11 or Wayland).");
        std::process::exit(1);
    }
    // One app per data folder; a scripted run and the gallery save no session and run beside it.
    // Before anything reads a folder of the app's: an older install's get their new names here.
    let claims = own_session && !options.gallery;
    let mut begun = rename::start(options.data_dir.as_deref(), claims, options.relaunched);
    let (data_dir, instance) = (begun.data_dir.clone(), begun.instance.take());
    timing::start(options.timing.clone());
    // The data folder's own logs, never sent anywhere: every panic, one timing line per boot.
    if let Some(dir) = &data_dir {
        log_panics(dir.join("crash.log"));
        timing::boot_log(dir.join("boot.log"));
        // Pasted images older than a week, on a thread of their own.
        let images = dir.join(pasted_images::PASTED_IMAGES_DIR);
        std::thread::spawn(move || pasted_images::prune_pasted_images(&images, SystemTime::now()));
    }
    let mut config = match &options.data_dir {
        Some(dir) => config::load_isolated(dir),
        None => config::load(data_dir.as_deref()),
    };
    // The last session's folders, where they lay in one that moved.
    let mut followed = config.config.clone();
    if begun.move_folders(&mut followed) {
        if let Err(e) = config.save(&followed) {
            log::error!("the moved folders were not saved: {e}");
        }
        config.config = followed;
    }
    // A project's folder that was getting another name as the last run ended: all that names it follows
    // before anything reads there.
    let cut_off = match &data_dir {
        Some(dir) if !options.gallery && (instance.is_some() || options.data_dir.is_some()) => {
            folder_move::finish_cut_off(dir, &mut config, &folder_move::Kept::here)
        }
        _ => Vec::new(),
    };
    // #500, #864: the commands this device confirmed, each entry opened with its key; one that
    // does not open (written outside Trunkr, left from before the seal) goes, and its command
    // asks again. The keystore only for a list: off Windows, opening it asks the OS. Saved only
    // by the run that owns the folder: a scripted run or the gallery beside the app would write
    // over the app's own saves.
    let listed = !trunkr_core::confirmed_commands::entries(&config.config).is_empty();
    let keystore = data_dir.as_deref().filter(|_| listed);
    let keystore = keystore.and_then(|dir| trunkr_secrets::SafeStorage::open_read_only(dir).ok());
    let (pruned, confirmed) = config::confirmed_at_start(&config.config, keystore.as_ref());
    if let Some(next) = pruned {
        if (instance.is_some() || options.data_dir.is_some())
            && let Err(e) = config.save(&next)
        {
            log::error!("the confirmed start commands were not saved: {e}");
        }
        config.config = next;
    }
    let active_theme = theme::from_config(&config.config);
    // #815: the themes folder before the panes start, so they open in the theme file in use. The
    // gallery shows the built-in look and leaves the folder alone.
    let data = data_dir.as_ref().filter(|_| !options.gallery);
    let themes = theme_files::open(data.map(|dir| dir.join(theme_files::FOLDER)));
    let in_use = theme_files::in_use_of(config.config.get("settings"));
    let (palette, theme_file) = themes.startup_palette(in_use, active_theme);
    // No config yet, so nobody's theme: the collection's first, once the platform says light or dark.
    let new_start = own_session && !options.gallery && config.fallback == Fallback::Missing;
    let frame_size = theme::frame_from_config(&config.config);
    let motion = trunkr_core::motion::Motion::from_settings(config.config.get("settings"));
    timing::mark("config-loaded");
    let discord = start_discord(&config.config);
    let pulse_settings = pulse::PulseSettings::from_config(&config.config);
    pulse::heal_profiles(&config.config);
    // #765: only the run that owns the folder starts and attaches holders; a scripted run beside
    // it would take the panes of the user's app. Opened before the launcher: its panes' ssh and
    // agent tools run the holders' copy of the helper (#806), which a spawn waits for (#844).
    let kept = data_dir
        .as_deref()
        .filter(|_| Flags::this_build().keep_terminals && instance.is_some())
        .map(holders::Holders::open);
    let mut launcher = launch::Launcher::new(&config.config, options.run, data_dir.as_deref());
    launcher.set_confirmed(&confirmed);
    if let Some(holders) = kept {
        launcher.keep_terminals(holders);
    }
    let kept_holders = launcher.holders().cloned();
    // One store for the panes' helpers and the Library.
    let sign_ins = data_dir.as_deref().filter(|_| Flags::this_build().mcp_library);
    let sign_ins = sign_ins.map(mcp_sign_in::open);
    if let Some(sign_ins) = &sign_ins {
        launcher.sign_in_with(sign_ins.clone());
    }
    let own = PaneLaunch {
        shell: options.shell.map(|kind| kind.as_str().to_owned()),
        ..launcher.fresh()
    };
    // The gallery shows no terminal, so it starts no shell.
    let start = (!options.gallery).then(|| {
        let mut saved = own_session.then(|| session::restore(&config.config)).flatten();
        // The session's terminals that run on from before. Without holders of its own (no lock on
        // the folder, no keystore) this run cannot show them, and must not start them again.
        let leaves = saved
            .iter()
            .flat_map(|s| &s.tabs)
            .flat_map(|t| trunkr_core::tree::all_leaf_ids(&t.tree));
        let leaves: Vec<String> = leaves.map(Into::into).collect();
        let runs_on = match data_dir.as_deref().filter(|_| !leaves.is_empty()) {
            Some(dir) => holders::RunsOn::of(dir, &leaves),
            None => Some(holders::RunsOn::default()),
        };
        let left =
            saved.as_mut().map(|s| s.leave_gone(|folder| launch::is_there(Path::new(folder))));
        // As this device connects with them: its own SSH key files (#569).
        let settings = config.config.get("settings");
        let profiles = config.config.get("sshProfiles").and_then(|p| p.as_array());
        let profiles: Vec<_> = profiles
            .into_iter()
            .flatten()
            .map(|p| trunkr_core::ssh::with_device_key(p, settings))
            .collect();
        // #765: what ran on since the last run.
        let found = launcher.holders().map(|holders| holders.find(&leaves)).unwrap_or_default();
        let ended = |(leaf, found): (&String, &Found)| match found {
            Found::Ended => trunkr_core::layout::pane_of(leaf),
            _ => None,
        };
        let ended: HashSet<PaneId> = found.iter().filter_map(ended).collect();
        // Who was at work when the last run ended, for the run that owns the folder alone.
        let owns = data_dir.as_deref().filter(|_| own_session && instance.is_some());
        let came = owns.map(|dir| come_back::CameBack::begin(dir, &config.config, &ended));
        if let (Some(came), Some(saved)) = (&came, &mut saved) {
            came.told_of(&mut saved.sessions);
        }
        let mut resumes = saved.as_ref().and_then(|s| {
            resume::Resumes::plan(&config.config, s.sessions.clone(), left.unwrap_or_default())
        });
        if let (Some(came), Some(resumes)) = (&came, &mut resumes) {
            resumes.go_on = came.going_on();
        }
        let runs = |leaf: &str| runs_on.as_ref().is_none_or(|on| on.runs(leaf));
        let start =
            (&launcher, profiles.as_slice(), resumes.as_ref(), &config.config, &runs as &RunsOn);
        // The user's own window opens on Home where there is nothing to come back to; a run that
        // measures or tests has panes to look at.
        let fresh = if own_session { 0 } else { options.panes as PaneId };
        (start_panes(saved, fresh, &own, start, found, palette), (runs_on, came))
    });
    let (start, left) = start.unzip();
    let (runs_on, came) = left.unzip();
    if launcher.holders().is_none() {
        launcher.leave_running(runs_on.flatten().unwrap_or_default());
    }
    let paneless =
        |first: &FirstPanes| first.tabs.iter().all(|t| layout::panes(t).is_empty()) && !own_session;
    if start.as_ref().is_some_and(paneless) {
        // Such a run without a pane has nothing to look at.
        std::process::exit(1);
    }
    timing::mark("shells-started");
    // A later start on this folder: it hands over, and the window comes forward.
    let (wake, woken) = async_channel::bounded::<()>(1);
    // Bring to front only for the run that owns the folder: one beside it would take its key.
    let owns_folder = instance.is_some();
    if let (Some(instance), Some(dir)) = (instance, data_dir.clone()) {
        if !instance.is_reachable() {
            log::warn!("a later start cannot bring this one forward yet");
        }
        std::thread::spawn(move || {
            instance.serve(&dir, || {
                let _ = wake.try_send(());
            })
        });
    }
    let app = gpui_platform::application();
    timing::mark("platform-ready");
    // Where the window stood at the last end, for the run that keeps that.
    let place = (own_session && !options.gallery && options.window_size.is_none())
        .then(|| WindowPlace::parse(config.config.get("ui")?.get("window")?))
        .flatten();
    let kept = place.as_ref().map(|place| place.view);
    let (w, h) = options.window_size.or(kept).unwrap_or(WINDOW_SIZE);
    if let Some(first) = &start {
        let line = themes.line(theme_file.as_deref());
        let text = app.text_system();
        trunkr_ui::init_fonts(&text);
        trunkr_ui::set_term_font(term_font_of(&config.config));
        first.sized(&first_sizes(&first.tabs, &config.config, (w, h), line, &text));
    }
    // Whether the browser pane can show a page here (#487), refined by the window gpui opens.
    browser_pane::note_page_support(None);
    app.run(move |cx: &mut App| {
        timing::mark("app-ready");
        timing::boot(BootPhase::Ready);
        cx.set_global(config::AppConfig(config));
        cx.set_global(config::Confirmed(confirmed));
        cx.set_global(pulse_settings);
        cx.set_global(holders::AppHolders(kept_holders));
        cx.set_global(mcp_sign_in::AppSignIns(sign_ins));
        // The account reads its store beside the config; the gallery has none.
        if !options.gallery {
            account::start(cx);
            updates::start(options.data_dir, cx);
            agents::look(cx);
            agents::remember_plans(cx);
            programs::remember(cx);
        }
        // Before any window or notification: Windows shows a notification under this identity.
        cx.set_app_identity(APP_ID, "Trunkr");
        if let Some(discord) = discord {
            cx.set_global(discord);
        }
        // Before the UI kit's init, which sets Graphite only when no chrome is set yet.
        // The folder first: the file's style comes from it (#997).
        cx.set_global(themes);
        let first = new_start.then(|| theme_files::start_new(theme::system_is_dark(cx), cx));
        let (palette, theme_file) = match first.flatten() {
            Some((palette, file)) => (palette, Some(file)),
            // The system may have turned since the last run.
            None if !options.gallery => {
                let follows = theme_system::at_start(theme::system_at_start(cx), cx);
                follows.unwrap_or((palette, theme_file))
            }
            None => (palette, theme_file),
        };
        theme::activate(palette, theme_file, cx);
        trunkr_ui::set_term_font(term_font_of(&cx.global::<config::AppConfig>().0.config));
        theme_files::watch(cx);
        theme_gallery::init(cx);
        cx.set_global(theme::ActiveFrame(frame_size));
        trunkr_ui::motion::start(cx, motion);
        if owns_folder {
            global_key::init(cx);
            // What a removal could not take away (#908), before an install can start.
            library_items::sweep_at_start(cx);
            // What an install of a gallery theme left when the app ended mid-way (#942).
            if let Some(data) = config::data_dir(cx) {
                theme_gallery::sweep_staging(&data);
                // What was read out for agents that go on elsewhere, once they have read it.
                let briefs = data.join(trunkr_pulse::handoff::HANDOFFS_DIR);
                let now = std::time::SystemTime::now();
                let clear = async move { trunkr_pulse::handoff::clear_ends(&briefs, now) };
                cx.background_executor().spawn(clear).detach();
            }
        }
        bind_all_keys(cx);
        mac_menu::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let (window_bounds, display_id) = window_at(place, options.window_size, cx);
        // The main window has no frame: its title bar is ours (`workspace::titlebar`). The gallery
        // keeps the system's, having none of its own.
        let window = WindowOptions {
            window_bounds: Some(window_bounds),
            display_id,
            titlebar: Some(TitlebarOptions {
                appears_transparent: !options.gallery,
                ..window_chrome::titlebar("Trunkr")
            }),
            // Everything fits down to there, and Windows Snap halves of a 1280-wide screen still
            // do.
            window_min_size: Some(size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
            app_id: linux_app_id(),
            ..Default::default()
        };
        let handle: AnyWindowHandle = if options.gallery {
            cx.open_window(window, |window, cx| cx.new(|cx| gallery::Gallery::new(window, cx)))
                .expect("could not open a window")
                .into()
        } else {
            let FirstPanes { tabs, shells, starts, kept_chats, chats, later } =
                start.expect("not the gallery, so the panes were started");
            let workspace = cx
                .open_window(window, |window, cx| {
                    browser_pane::note_page_support(Some(window));
                    cx.new(|cx| {
                        let mut ws =
                            Workspace::new(tabs, shells, launcher, own_session, window, cx);
                        // The panes were started before anyone asked the system.
                        ws.recolour_panes(palette.terminal, cx);
                        for (id, starting) in starts {
                            ws.follow_start(id, starting, cx);
                        }
                        if !kept_chats.is_empty() {
                            ws.rejoin_chats(kept_chats, window, cx);
                        }
                        if let Some(came) = came.flatten() {
                            ws.come_back(came, later, window, cx);
                        }
                        if !chats.is_empty() {
                            ws.begin_chats(chats, window, cx);
                        }
                        ws.tell_cut_off(cut_off, cx);
                        ws
                    })
                })
                .expect("could not open a window");
            if trunkr_core::flags::Flags::this_build().port_forwards {
                port_forward::PortForwards::install(workspace, cx);
            }
            servers::Servers::install(workspace, cx);
            // A click on an agent's notification brings its pane forward.
            cx.on_system_notification_response(move |response, cx| {
                let _ = workspace.update(cx, |ws, window, cx| {
                    ws.show_pane_of(&response.tag, window, cx);
                });
            });
            cx.spawn(async move |cx| {
                while woken.recv().await.is_ok() {
                    cx.update(|cx| {
                        cx.activate(true);
                        let _ = workspace.update(cx, |_, window, _| window.activate_window());
                    });
                }
            })
            .detach();
            workspace.into()
        };
        timing::mark("window-open");
        timing::boot(BootPhase::Window);
        let _ = handle.update(cx, |_, window, _| {
            window.on_next_frame(|_, _| timing::boot(BootPhase::Paint));
        });
        cx.spawn(async |cx| {
            cx.background_executor().timer(Duration::from_millis(BOOT_PAINT_DEADLINE_MS)).await;
            timing::boot_flush(&format!("no first frame within {BOOT_PAINT_DEADLINE_MS}ms"));
        })
        .detach();
        cx.activate(true);
        match script {
            Some(script) => script::run(handle, script, cx),
            None => run_script(handle, options.actions, options.keys, cx),
        }
        timing::boot(BootPhase::Setup);
    });
}

/// The main window's size when nothing says another.
const WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);

/// Where the main window opens, and on which screen: at `place`, as far as the screens there are
/// have room for it, else `asked` or [`WINDOW_SIZE`] big in the middle of the main one.
fn window_at(
    place: Option<WindowPlace>,
    asked: Option<(f32, f32)>,
    cx: &App,
) -> (WindowBounds, Option<gpui::DisplayId>) {
    let (screens, there) = screens(cx.primary_display(), cx);
    let opens = place.and_then(|place| Some((place.maximised, place.on(&there)?)));
    let Some((maximised, (Rect { x, y, w, h }, screen))) = opens else {
        let (w, h) = asked.unwrap_or(WINDOW_SIZE);
        return (WindowBounds::Windowed(Bounds::centered(None, size(px(w), px(h)), cx)), None);
    };
    let at = Bounds::new(gpui::point(px(x), px(y)), size(px(w), px(h)));
    let at = if maximised { WindowBounds::Maximized(at) } else { WindowBounds::Windowed(at) };
    (at, Some(screens[screen].id()))
}

/// The start of the options of a window that opens at `at`, as `window` says where it is itself: its
/// place, whole on the screen under its corner, and that screen. Without the screen Windows takes
/// the main one, and the middle of it where the place is not on that.
fn placed(at: Bounds<gpui::Pixels>, window: &Window, cx: &App) -> WindowOptions {
    let (mut screens, mut there) = screens(window.display(cx), cx);
    // There each screen counts from its own corner: the place says nothing of the others.
    if cfg!(target_os = "macos") {
        screens.truncate(1);
        there.truncate(1);
    }
    let opens = window_place::beside(screen_rect(at), &there);
    let bounds = opens.map_or(at, |(Rect { x, y, w, h }, _)| {
        Bounds::new(gpui::point(px(x), px(y)), size(px(w), px(h)))
    });
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: opens.map(|(_, screen)| screens[screen].id()),
        ..WindowOptions::default()
    }
}

/// The screens there are, `first` first, and as [`trunkr_core::window_place`] has them.
fn screens(
    first: Option<Rc<dyn gpui::PlatformDisplay>>,
    cx: &App,
) -> (Vec<Rc<dyn gpui::PlatformDisplay>>, Vec<Screen>) {
    let first = first.map(|screen| screen.id());
    let mut screens = cx.displays();
    screens.sort_by_key(|screen| Some(screen.id()) != first);
    let there = screens
        .iter()
        .map(|s| Screen { name: screen_name(&**s), area: screen_rect(s.visible_bounds()) })
        .collect();
    (screens, there)
}

/// `bounds` as [`trunkr_core::window_place`] has them.
fn screen_rect(bounds: Bounds<gpui::Pixels>) -> Rect {
    let (at, size) = (bounds.origin, bounds.size);
    Rect { x: at.x.into(), y: at.y.into(), w: size.width.into(), h: size.height.into() }
}

/// What a screen is known by in the next run.
fn screen_name(screen: &dyn gpui::PlatformDisplay) -> Option<String> {
    screen.uuid().ok().map(|id| id.to_string())
}

/// How the start's shells are made: the launcher, `sshProfiles`, what the restore resumes
/// (`resume`), the config, whose workspaces give their panes a shell
/// and a run-on-open command, and which leaves' terminals still run, or may.
type Start<'a> = (
    &'a launch::Launcher,
    &'a [serde_json::Value],
    Option<&'a resume::Resumes>,
    &'a Config,
    &'a RunsOn<'a>,
);
type RunsOn<'a> = dyn Fn(&str) -> bool + 'a;

/// What the window opens with: its tabs, what each pane shows at first, and the starts of those
/// whose program is not up yet.
struct FirstPanes {
    tabs: Tabs,
    shells: Vec<(PaneId, PaneLaunch, pane::Shell)>,
    starts: Vec<(PaneId, Starting)>,
    /// The chats whose agent ran on.
    kept_chats: Vec<(PaneId, KeptChat)>,
    /// The panes whose agent shows as a chat: they start once the window is there.
    chats: Vec<(PaneId, launch::Launch, workspace::chat::ChatStart)>,
    /// The terminals whose agent goes on by itself: one after the other, once the window is there.
    later: Vec<(PaneId, Later)>,
}

impl FirstPanes {
    fn of(tabs: Tabs) -> FirstPanes {
        let (shells, starts, chats) = (Vec::new(), Vec::new(), Vec::new());
        FirstPanes { tabs, shells, starts, kept_chats: Vec::new(), chats, later: Vec::new() }
    }

    /// Their programs start now, in the size their panes will have ([`first_sizes`]).
    fn sized(&self, sizes: &HashMap<PaneId, trunkr_term::WindowSize>) {
        for (id, starting) in &self.starts {
            if let Some(size) = sizes.get(id) {
                starting.sized(*size);
            }
        }
    }
}

/// The tabs to open and a shell for each of their panes: the saved session, or else one tab of
/// `count` panes with the picks `own`, none for 0.
fn start_panes(
    saved: Option<session::Restored>,
    count: PaneId,
    own: &PaneLaunch,
    start: Start<'_>,
    found: HashMap<String, Found>,
    theme: Palette,
) -> FirstPanes {
    if let Some(restored) = saved.and_then(|s| Tabs::from_session(s.tabs, s.active)) {
        return start_shells(restored, start, found, theme);
    }
    if count == 0 {
        return FirstPanes::of(Tabs::empty());
    }
    let picks: Vec<(PaneId, PaneLaunch)> = (1..=count).map(|id| (id, own.clone())).collect();
    // Fresh panes resume nothing.
    let start: Start<'_> = (start.0, start.1, None, start.3, &|_| false);
    start_shells(Tabs::new(&picks), start, HashMap::new(), theme)
}

/// A shell for every pane of `tabs`, in its leaf's folder with its shell and command, else its
/// project's (an SSH leaf's ssh), started on a thread of its own ([`Starting`]) until the window has
/// a size for it. A browser pane gets none. A pane whose program ran on shows that one (`found`, by
/// leaf), and where it cannot, it starts nothing beside it.
fn start_shells(
    mut tabs: Tabs,
    (launcher, profiles, resumes, config, runs): Start<'_>,
    mut found: HashMap<String, Found>,
    theme: Palette,
) -> FirstPanes {
    let no_shell = |id: &PaneId| tabs.leaf(*id).is_some_and(needs_no_shell);
    let ids: Vec<PaneId> = tabs.iter().flat_map(layout::panes).filter(|id| !no_shell(id)).collect();
    let leaves: Vec<PaneLaunch> =
        ids.iter().filter_map(|id| tabs.leaf(*id).map(PaneLaunch::of_leaf)).collect();
    launcher.settle_askpass(&leaves, profiles);
    let levels = workspace::projects::launches(config, &tabs);
    let mut left = trunkr_pulse::agent_session::left_states(config.get("lastLayout"));
    let FirstPanes { tabs: _, mut shells, mut starts, mut kept_chats, mut chats, mut later } =
        FirstPanes::of(Tabs::empty());
    for id in ids {
        let mut launch = tabs.leaf(id).map(PaneLaunch::of_leaf).unwrap_or_default();
        if let Some(session) = launch::give_ssh_session(&mut launch) {
            tabs.set_ssh_session(id, &session);
        }
        let workspace = tabs.tab_of(id).and_then(|i| levels.get(i)).cloned().unwrap_or_default();
        // #765: a pane whose program ran on in its holder shows it again, started and resumed
        // nothing; it still runs its Claude session, and its agents' tools answer again.
        // shortcut: an SSH pane's askpass lease was spent at its login.
        let leaf = layout::leaf_id(id);
        let found = found.remove(&leaf);
        let runs = match &found {
            None => runs(&leaf).then_some(holders::MAY_RUN),
            Some(Found::Ended) => None,
            Some(Found::Stuck) => Some(holders::AGENT_MAY_RUN),
            Some(_) => Some(holders::MAY_RUN),
        };
        let tools_again = |tools: Option<holders::KeptTools>| {
            if tools.is_some_and(|tools| !launcher.restore_tools(id, &workspace, &tools)) {
                log::warn!("pane {id}: its agent tools from before do not answer again");
            }
        };
        match found {
            Some(Found::Terminal(mut kept)) => {
                let label = launcher.ssh_label(&launch, profiles);
                let tools = kept.tools.take();
                match pane::Shell::kept(*kept, label, theme.terminal) {
                    Ok(shell) => {
                        tools_again(tools);
                        let session = resumes.and_then(|resumes| resumes.session(id));
                        shells.push((id, launch, shell.resumed(session).left(left.remove(&id))));
                        continue;
                    }
                    Err(e) => {
                        log::error!("pane {id}: its holder runs, but no terminal on it: {e:#}")
                    }
                }
            }
            Some(Found::Chat(mut kept)) => {
                tools_again(kept.tools.take());
                // The layout can be from a moment before the pane showed it.
                launch.chat = true;
                let session = resumes.and_then(|resumes| resumes.session(id));
                let shell = pane::Shell::resting(kept.cwd.clone(), theme);
                shells.push((id, launch, shell.resumed(session).left(left.remove(&id))));
                kept_chats.push((id, *kept));
                continue;
            }
            Some(Found::Ended | Found::Stuck) | None => {}
        }
        let mut launched = match runs {
            Some(why) => Err(why.to_owned()),
            None => launcher.launch_pane(id, &launch, &workspace, profiles),
        };
        if let Ok(started) = &mut launched {
            started.comes_from(tabs.tab_of(id).and_then(|index| tabs.place(index)));
        }
        let resumed = match (&mut launched, resumes) {
            (Ok(started), Some(resumes)) => resumes.apply(id, &launch, started),
            // It waits in the pane until that starts.
            (Err(_), Some(resumes)) => resumes.session(id),
            _ => None,
        };
        let goes_on = resumed.is_some() && resumes.is_some_and(|resumes| resumes.goes_on(id));
        let label = launcher.ssh_label(&launch, profiles);
        let pending = pane::Shell::pending(&launched, label.clone(), theme);
        let kind = launcher.shell_kind(&launch, &workspace);
        let chat = workspace::chat::chat_start(&launch, kind, &launched).and_then(Result::ok);
        // A chat reads its conversation and says again how it stood: no news. One that worked
        // ended with the app.
        let rested = left.remove(&id).filter(|l| chat.is_some() && l.state != AgentState::Working);
        let shell = pending.named(&launch).resumed(resumed).left(rested);
        shells.push((id, launch.clone(), shell));
        if let (Some(chat), Ok(_)) = (chat, &launched) {
            chats.extend(launched.ok().map(|launch| (id, launch, chat)));
            continue;
        }
        if goes_on {
            match (in_the_way(&launched), launched) {
                (None, Ok(launch)) => {
                    later.push((id, Later::Starts(Box::new(launch), label)));
                    continue;
                }
                (why, back) => {
                    later.push((
                        id,
                        Later::Cannot(why.unwrap_or(trunkr_pulse::come_back::Why::Start)),
                    ));
                    launched = back;
                }
            }
        }
        let start = pane::Shell::start_pane;
        starts.push((id, Starting::begin(id, launched, label, theme, None, start)));
    }
    FirstPanes { tabs, shells, starts, kept_chats, chats, later }
}

/// `--actions`, then `--keys`, into `handle`'s window.
fn run_script(handle: AnyWindowHandle, actions: Vec<String>, keys: Vec<String>, cx: &mut App) {
    if actions.is_empty() && keys.is_empty() {
        return;
    }
    cx.spawn(async move |cx| {
        for entry in actions {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let _ = handle.update(cx, |_, window, cx| {
                let action =
                    parse_action(&entry).map_err(|e| e.to_string()).and_then(|(name, data)| {
                        cx.build_action(name, data).map_err(|e| e.to_string())
                    });
                match action {
                    Ok(action) => window.dispatch_action(action, cx),
                    Err(e) => log::error!("--actions: {entry}: {e}"),
                }
            });
        }
        timing::mark("actions-done");
        if keys.is_empty() {
            return;
        }
        // Give a `--run` command time to start before the keys arrive.
        cx.background_executor().timer(Duration::from_millis(1000)).await;
        for key in keys {
            let wait = handle.update(cx, |_, window, cx| press_key(&key, window, cx));
            match wait {
                Ok(Ok(ms)) => cx.background_executor().timer(Duration::from_millis(ms)).await,
                Ok(Err(e)) => log::error!("--keys: {e}"),
                Err(_) => return,
            }
        }
        timing::mark("keys-done");
    })
    .detach();
}

/// One `--keys` entry into `window`: a keystroke pressed and let go (`ctrl-shift-a`), the held
/// modifiers alone (`mods:ctrl+shift`, `mods:` for none) or a pause (`wait:500`). The time to
/// wait after it, in ms, or why the entry is no key.
fn press_key(key: &str, window: &mut Window, cx: &mut App) -> Result<u64, String> {
    if let Some(ms) = key.strip_prefix("wait:") {
        return ms.trim().parse().map_err(|_| format!("{key}: not a time in ms"));
    }
    if let Some(held) = key.strip_prefix("mods:") {
        let modifiers = Modifiers {
            control: held.contains("ctrl"),
            alt: held.contains("alt"),
            shift: held.contains("shift"),
            platform: held.contains("cmd"),
            function: false,
        };
        let event = ModifiersChangedEvent { modifiers, capslock: Default::default() };
        window.dispatch_event(PlatformInput::ModifiersChanged(event), cx);
        return Ok(150);
    }
    let keystroke = Keystroke::parse(key).map_err(|e| format!("{key}: {e}"))?;
    window.dispatch_keystroke(keystroke.clone(), cx);
    // And let go of it, as a keyboard does: a second press is no auto-repeat. It comes on its own,
    // once all that the press put off is done.
    window.defer(cx, |window, cx| {
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    });
    Ok(150)
}

/// One `--actions` entry: the action's name, and its data if it has any (`name=<json>`).
fn parse_action(entry: &str) -> serde_json::Result<(&str, Option<serde_json::Value>)> {
    match entry.split_once('=') {
        Some((name, data)) => Ok((name.trim(), Some(serde_json::from_str(data)?))),
        None => Ok((entry, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::{list, own_session, parse_action, parse_options};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use trunkr_core::names;

    /// #1009: the update test's run of N types its command and runs its script, and is still the
    /// session whose terminals the update keeps.
    #[cfg(debug_assertions)]
    #[test]
    fn a_scripted_run_is_the_users_session_only_when_it_says_so() {
        let own = |args: &[&str]| {
            own_session(&parse_options(args.iter().map(|a| a.to_string()).collect()).unwrap())
        };
        assert!(own(&[]));
        assert!(!own(&["--run", "ping -t 127.0.0.1", "--script", "a.txt"]));
        assert!(!own(&["--panes", "2"]));
        assert!(own(&["--own-session", "--run", "ping -t 127.0.0.1", "--script", "a.txt"]));
    }

    /// A run on a data folder of its own never reaches the user's agents: an early one put its
    /// hook into the real `~/.claude`. Decided once per process, so in one of its own (the test
    /// below), with the user's Claude Code folder named in the environment, as a pane has it.
    #[cfg(debug_assertions)]
    #[test]
    fn a_run_on_a_data_dir_heals_nothing_outside_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let (data, users) = (dir.path().join("data"), dir.path().join("users"));
        std::fs::create_dir_all(&users).unwrap();
        let mut run = std::process::Command::new(std::env::current_exe().unwrap());
        run.args(["--exact", "tests::heals_in_the_data_dir_of_its_process", "--ignored"])
            .env(HEALED_DATA_DIR, &data)
            .env("CLAUDE_CONFIG_DIR", &users)
            .env_remove(super::paths::TEST_HOME_VAR);
        let out = run.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        assert!(trunkr_pulse::hooks::hook_path(&data.join("home/.claude")).is_file());
        assert!(
            data.join("home")
                .join(names::HOME_DIR)
                .join("claude-profiles/work/settings.json")
                .is_file()
        );
        assert_eq!(std::fs::read_dir(&users).unwrap().count(), 0, "the user's own folder");
        let beside: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(beside.len(), 2, "{beside:?}");
    }

    /// The data folder of [`heals_in_the_data_dir_of_its_process`].
    #[cfg(debug_assertions)]
    const HEALED_DATA_DIR: &str = "TRUNKR_TEST_HEALED_DATA_DIR";

    /// The run of [`a_run_on_a_data_dir_heals_nothing_outside_of_it`], as `main` begins one.
    #[cfg(debug_assertions)]
    #[test]
    #[ignore = "run by a_run_on_a_data_dir_heals_nothing_outside_of_it"]
    fn heals_in_the_data_dir_of_its_process() {
        let Some(data) = std::env::var_os(HEALED_DATA_DIR).map(PathBuf::from) else { return };
        let args = ["--data-dir".to_owned(), data.to_str().unwrap().to_owned()];
        super::choose_home(&parse_options(args.into()).unwrap());
        let config = json!({"settings": {"pulse": {"enabled": true}},
            "claudeAccounts": [{"id": "work", "kind": "login"}]});
        let config = config.as_object().unwrap();
        // Never on to the healing with a folder that is not this run's.
        let (main, profiles) = super::pulse::claude_dirs(config).unwrap();
        for dir in profiles.iter().chain([&main]) {
            assert!(dir.starts_with(&data), "{}", dir.display());
        }
        super::pulse::heal_profiles(config).unwrap().join().unwrap();
        // And a pane's programs find that home: said for the pane itself, as Windows' registry
        // would bring the user's variables back.
        let pane = super::launch::Launcher::new(config, None, None).launch(1, &Default::default());
        let var = |key: &str| pane.spec.env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap().unwrap();
        assert_eq!(PathBuf::from(home), data.join("home"));
        assert_eq!(var("CLAUDE_CONFIG_DIR"), Some(None));
        assert_eq!(std::env::var_os("CLAUDE_CONFIG_DIR"), None);
    }

    #[test]
    fn a_script_without_its_file_ends_the_start() {
        let script = |args: &[&str]| {
            parse_options(args.iter().map(|a| a.to_string()).collect()).map(|o| o.script)
        };
        let refused = Err("--script and --script-out need a file or folder");
        assert_eq!(script(&["--script"]), refused);
        assert_eq!(script(&["--script", "--panes", "2"]), refused);
        assert_eq!(script(&["--script", "a.txt", "--script-out"]), refused);
        assert_eq!(script(&["--script", "a.txt"]), Ok(Some(PathBuf::from("a.txt"))));
    }

    #[test]
    fn a_data_dir_without_a_folder_ends_the_start() {
        let dir = |args: &[&str]| {
            parse_options(args.iter().map(|a| a.to_string()).collect()).map(|o| o.data_dir)
        };
        let refused = Err("--data-dir needs a folder");
        assert_eq!(dir(&["--data-dir"]), refused);
        assert_eq!(dir(&["--data-dir", ""]), refused);
        assert_eq!(dir(&["--data-dir", "  "]), refused);
        assert_eq!(dir(&["--data-dir", "--panes", "2"]), refused);
        assert_eq!(dir(&[r"--data-dir=C:\tmp\smoke"]), refused);
        // `--panes $n` with `$n` unset swallows `--data-dir`; its folder must not be lost quietly.
        assert_eq!(dir(&["--panes", "--data-dir", r"C:\tmp\smoke"]), refused);
        assert_eq!(
            dir(&["--panes", "2", "--data-dir", r"C:\tmp\smoke"]),
            Ok(Some(PathBuf::from(r"C:\tmp\smoke")))
        );
        assert_eq!(dir(&["--panes", "2"]), Ok(None));
    }

    /// Tab 1 (panes 1 and 2) on the workspace "w", whose panes run `shell` and `echo ws`, and a
    /// plain tab with pane 3, started as a restore starts them. `confirmed`: `echo ws` was
    /// confirmed on this device (#500).
    fn restore(
        shell: &str,
        confirmed: bool,
        launcher: impl FnOnce(&super::Config) -> super::launch::Launcher,
    ) -> (super::Tabs, HashMap<super::PaneId, super::pane::Shell>) {
        restore_where(shell, confirmed, launcher, &|_| false)
    }

    /// [`restore`], with the leaves whose terminal from before runs on, or may.
    fn restore_where(
        shell: &str,
        confirmed: bool,
        launcher: impl FnOnce(&super::Config) -> super::launch::Launcher,
        runs: &super::RunsOn,
    ) -> (super::Tabs, HashMap<super::PaneId, super::pane::Shell>) {
        use super::{PaneLaunch, Tabs};
        let mut config =
            trunkr_config::store::ConfigFile::detached(super::Platform::current()).config;
        let w = json!({"id": "w", "name": "W", "rootCwd": "/", "shell": shell,
            "startCommand": "echo ws"});
        config.insert("workspaces".into(), json!([w]));
        let mut launcher = launcher(&config);
        let here = if confirmed { vec!["echo ws".to_owned()] } else { Vec::new() };
        launcher.set_confirmed(&here);
        let mut tabs = Tabs::new(&[(1, PaneLaunch::default()), (2, PaneLaunch::default())]);
        tabs.set_workspace(0, Some(("w".into(), "/".into())));
        tabs.open_tab(3, &PaneLaunch::default());
        let theme =
            trunkr_core::theme_file::Palette::builtin(trunkr_core::palette::ThemeId::default());
        let start = (&launcher, &[][..], None, &config, runs);
        let first = super::start_shells(tabs, start, HashMap::new(), theme);
        assert_eq!(first.shells.len(), first.starts.len(), "each pane shows from the start");
        let started = |(id, start): (_, super::Starting)| (id, start.wait().expect("no terminal"));
        (first.tabs, first.starts.into_iter().map(started).collect())
    }

    /// #424: after a restart a workspace's panes start with its shell and run-on-open command,
    /// as they do from Home, not with the settings' ones.
    #[test]
    fn a_restored_workspace_pane_starts_with_the_workspaces_command() {
        // One that is there wherever the tests run ($SHELL may be unset).
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let (_, shells) = restore(shell, true, |c| super::launch::Launcher::new(c, None, None));
        let lines = |id| shells[&id].lines();
        assert_eq!(lines(1), ["echo ws"]);
        assert_eq!(lines(2), ["echo ws"]);
        assert!(lines(3).is_empty(), "a plain tab has no workspace");
    }

    /// #500: a restored pane whose workspace command came through a sync and was never
    /// confirmed here starts without it, and says which one waits.
    #[test]
    fn a_restored_pane_starts_without_a_command_never_confirmed_here() {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let (_, shells) = restore(shell, false, |c| super::launch::Launcher::new(c, None, None));
        let shell = |id| &shells[&id];
        assert!(shell(1).lines().is_empty());
        assert_eq!(shell(1).held.as_deref(), Some("echo ws"));
        assert_eq!(shell(3).held, None, "a plain tab has no command");
    }

    /// WHEN a pane's terminal from before runs on, or may, and cannot be shown THEN the start opens
    /// nothing beside it: no shell, no command.
    #[test]
    fn a_pane_whose_terminal_may_run_on_is_not_started_beside_it() {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let launcher = |c: &super::Config| super::launch::Launcher::new(c, None, None);
        let (tabs, shells) = restore_where(shell, true, launcher, &|leaf| leaf == "pane-1");
        assert_eq!(super::layout::panes(tabs.iter().next().unwrap()), [1, 2]);
        let shell = |id| &shells[&id];
        assert_eq!(shell(1).refusal.as_deref(), Some(super::holders::MAY_RUN));
        assert!(shell(1).lines().is_empty() && shell(1).pid().is_none());
        assert_eq!(shell(2).refusal, None);
    }

    /// WHEN the app starts again THEN a chat that was done is as it was when the app closed, with
    /// what the user put on it; one that worked then did not run on, nor did a terminal's agent.
    #[test]
    fn a_chat_at_rest_is_as_it_was_at_the_next_start() {
        use super::{AgentState, PaneLaunch, Tabs};
        let here = std::env::temp_dir();
        let pane = |chat| PaneLaunch {
            chat,
            cwd: Some(here.clone()),
            start_command: Some("claude".into()),
            ..PaneLaunch::default()
        };
        let tabs = Tabs::new(&[(1, pane(true)), (2, pane(true)), (3, pane(false))]);
        let done = json!({"is": "done", "since": 5, "seen": true, "put": {"later": null}});
        let works = json!({"is": "working", "since": 5, "seen": false});
        let trees = [("pane-1", &done), ("pane-2", &works), ("pane-3", &done)]
            .map(|(id, left)| json!({"tree": {"type": "leaf", "id": id, "agentState": left}}));
        let mut config =
            trunkr_config::store::ConfigFile::detached(super::Platform::current()).config;
        config.insert("lastLayout".into(), json!({"tabs": trees}));
        let launcher = super::launch::Launcher::new(&config, None, None);
        let theme =
            trunkr_core::theme_file::Palette::builtin(trunkr_core::palette::ThemeId::default());
        let start: super::Start = (&launcher, &[], None, &config, &|_| false);
        let first = super::start_shells(tabs, start, HashMap::new(), theme);
        assert_eq!(first.chats.len(), 2, "two chats start");
        let left: Vec<_> = first.shells.iter().map(|(_, _, shell)| shell.left).collect();
        let first = left[0].expect("nobody knows how it stood");
        assert_eq!((first.state, first.seen), (AgentState::Done, true));
        assert_eq!(first.put, Some(trunkr_pulse::later::Put::Later(None)));
        assert_eq!(left[1..], [None, None]);
    }

    /// #424: a restored pane whose shell this machine lacks keeps its leaf (name, colour,
    /// command), so neither the session nor the synced workspace loses it.
    #[test]
    fn a_restored_pane_whose_shell_cannot_start_keeps_its_place() {
        let (tabs, shells) = restore("sh", true, super::launch::Launcher::without_shells);
        assert_eq!(super::layout::panes(tabs.iter().next().unwrap()), [1, 2]);
        let refused = |id| shells[&id].refusal.clone();
        assert!(refused(1).is_some_and(|why| why.starts_with("Could not start the shell")));
        assert!(refused(2).is_some());
    }

    /// Ctrl+Insert copies and Shift+Insert pastes in a pane off macOS, as in a text field,
    /// instead of reaching the shell as `ESC[2;5~` / `ESC[2;2~`.
    #[test]
    fn the_insert_chords_copy_and_paste_in_a_terminal() {
        let keys = super::key_bindings(None);
        let action = terminal_action(&keys);
        let off_mac = |name| (!cfg!(target_os = "macos")).then_some(name);
        assert_eq!(action("ctrl-insert"), off_mac("terminal::Copy"));
        assert_eq!(action("shift-insert"), off_mac("terminal::Paste"));
    }

    /// What a pane runs for `stroke`: the last Terminal binding that matches, as gpui picks it.
    fn terminal_action(keys: &[gpui::KeyBinding]) -> impl Fn(&str) -> Option<&'static str> + '_ {
        move |stroke| {
            let typed = [gpui::Keystroke::parse(stroke).unwrap()];
            let terminal = |b: &&gpui::KeyBinding| {
                b.predicate().is_some_and(|p| p.to_string() == "Terminal")
                    && b.match_keystrokes(&typed) == Some(false)
            };
            keys.iter().rev().find(terminal).map(|b| b.action().name())
        }
    }

    /// Ctrl+V pastes in a pane off macOS, as dictation apps send it, and Ctrl+Shift+V still does
    /// (#1204).
    #[test]
    fn ctrl_v_pastes_in_a_terminal_beside_ctrl_shift_v() {
        let keys = super::key_bindings(None);
        let action = terminal_action(&keys);
        let off_mac = |name| (!cfg!(target_os = "macos")).then_some(name);
        assert_eq!(action("ctrl-v"), off_mac("terminal::Paste"));
        assert_eq!(action("ctrl-shift-v"), off_mac("terminal::Paste"));
    }

    /// An action the user put on Ctrl+V keeps it: the pane does not take it for the paste (#1204).
    #[test]
    fn ctrl_v_stays_with_an_action_the_user_gave_it() {
        let config: trunkr_config::repair::Config =
            serde_json::from_value(json!({"settings": {"keybindings": {"new-tab": "Ctrl+V"}}}))
                .unwrap();
        let keys = super::key_bindings(Some(&config));
        assert_eq!(terminal_action(&keys)("ctrl-v"), None);
        let typed = [gpui::Keystroke::parse("ctrl-v").unwrap()];
        let ctrl_v = keys.iter().filter(|b| b.match_keystrokes(&typed) == Some(false));
        assert!(ctrl_v.map(|b| b.action().name()).any(|n| n == "workspace::NewTab"));
    }

    #[test]
    fn the_app_id_names_the_linux_desktop_entry() {
        // The package installs `ci/linux/<app id>.desktop`; its `StartupWMClass` is the X11 match.
        let entry = include_str!("../../../ci/linux/trunkr.desktop");
        assert!(entry.contains("\nStartupWMClass=trunkr\n"));
        let expected = cfg!(target_os = "linux").then(|| "trunkr".to_string());
        assert_eq!(super::linux_app_id(), expected);
    }
    use serde_json::json;

    #[test]
    fn a_list_splits_at_commas_outside_json_data() {
        let l = |s: &str| list(Some(s.to_owned()));
        assert_eq!(l("a, b,c"), ["a", "b", "c"]);
        assert_eq!(
            l(r#"x::A={"kind":"down","col":3},x::B,x::C={"v":[1,2]}"#),
            [r#"x::A={"kind":"down","col":3}"#, "x::B", r#"x::C={"v":[1,2]}"#]
        );
        // A comma or brace inside a string, and an escaped quote, are data too.
        assert_eq!(l(r#"x::A={"t":"a,}\"b"},y"#), [r#"x::A={"t":"a,}\"b"}"#, "y"]);
        assert_eq!(list(None), Vec::<String>::new());
    }

    #[test]
    fn actions_with_and_without_data() {
        assert_eq!(parse_action("workspace::NewTab").unwrap(), ("workspace::NewTab", None));
        assert_eq!(
            parse_action(r#"workspace::SetTheme={"id":"light"}"#).unwrap(),
            ("workspace::SetTheme", Some(json!({"id": "light"})))
        );
        assert!(parse_action("workspace::SetTheme={id:light}").is_err());
        assert_eq!(
            parse_action(r#"workspace::SetTheme = {"id": "nord"}"#).unwrap().0,
            "workspace::SetTheme"
        );
    }
}
