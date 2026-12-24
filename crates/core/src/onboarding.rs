//! Onboarding's UI-free half (Electron's `src/shared/whats-new.ts`, `changelog.ts`,
//! `tour-steps.ts`, `secure-storage.ts` and `community.ts`, and the boot decisions of
//! `src/renderer/main.ts` and `app-shell.ts`, at 1d9af70f): which card a launch puts up, the
//! release notes it shows, the tour's steps and the keystore notice. An empty answer means no card
//! at all, never an empty one.
//!
//! The flags live in the config's `ui`, as Electron keeps them: `welcomeSeen`, `tourDone`,
//! `lastSeenVersion`. `ui` does not ride sync, so two devices on different versions never
//! overwrite each other's. Whoever writes `ui` back must keep all three, or the cards return.

use crate::js::js_space;
use crate::keybindings::{Action, PaneRow, ResolvedBindings, chord_tokens, pane_keymap_rows};
use serde_json::Value;
use std::cmp::Reverse;

/// Where bug reports go since the in-app form was removed (#865): the community Discord, whose
/// `/bug` command turns a report into an issue. A permanent invite, so no shipped build points at
/// an expired one.
pub const COMMUNITY_DISCORD_URL: &str = "https://discord.gg/cM8n5sAYU3";

// ---- Welcome card and tour ----------------------------------------------------------------------

/// The device-local onboarding flags from the config's `ui`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiFlags {
    /// The welcome card was shown here, or the device booted signed in and never needed it.
    pub welcome_seen: bool,
    /// The tour ran here once. Set the moment it starts: a crash inside it, or a second account
    /// registered on this device later, stays quiet.
    pub tour_done: bool,
    /// The version this device last recorded for "What's new"; `None` for a build before it.
    pub last_seen_version: Option<String>,
}

impl UiFlags {
    /// Only a real `true` counts. A hand-edited `"yes"` reads as not yet, where Electron would
    /// take it as a truthy `tourDone`.
    pub fn from_ui(ui: &Value) -> UiFlags {
        let flag = |key: &str| ui.get(key).and_then(Value::as_bool) == Some(true);
        UiFlags {
            welcome_seen: flag("welcomeSeen"),
            tour_done: flag("tourDone"),
            last_seen_version: ui.get("lastSeenVersion").and_then(Value::as_str).map(str::to_owned),
        }
    }
}

/// Whether this boot puts up the welcome card: signed out, and never seen on this device. The
/// account is optional, so the card is a welcome, not a gate. Leaving it marks it seen, and so
/// does a boot signed in (offline counts): a later logout must not bring it back.
pub fn shows_welcome_card(signed_in: bool, flags: &UiFlags) -> bool {
    !signed_in && !flags.welcome_seen
}

/// How the welcome card was left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeResult {
    /// "Continue without an account".
    Guest,
    SignedIn,
    Registered,
}

/// Whether the tour starts after the welcome card. Only a new user gets it: a registration, or
/// "continue without an account" on a fresh install. A sign-in is an existing user, and so is a
/// device that updated into this build signed out. A boot without the card never starts it; the
/// Settings replay ignores all of this.
///
/// `fresh_install`: this launch created the config, sampled before the first load.
pub fn starts_tour(left_with: WelcomeResult, fresh_install: bool, flags: &UiFlags) -> bool {
    !flags.tour_done
        && match left_with {
            WelcomeResult::Registered => true,
            WelcomeResult::Guest => fresh_install,
            WelcomeResult::SignedIn => false,
        }
}

// ---- What's new ---------------------------------------------------------------------------------

/// A plain `X.Y.Z`. Ordered field by field, numerically, so 0.9.0 < 0.10.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

/// Strict `X.Y.Z`, surrounding whitespace tolerated. Anything else (a pre-release suffix, a
/// hand-edited config, `""`) is `None`, which every caller reads as "unknown" rather than guessing.
/// A part past `u64` is `None` too, where JavaScript would read it as a rounded float.
pub fn parse_version(s: &str) -> Option<Version> {
    let mut parts = s.trim_matches(js_space).split('.');
    let mut part = || {
        let p = parts.next().filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        p?.parse::<u64>().ok()
    };
    let v = Version { major: part()?, minor: part()?, patch: part()? };
    parts.next().is_none().then_some(v)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Feature,
    Improvement,
    Fix,
    /// Its own kind, not a fix: anything that closed or narrowed an attack path, written as what
    /// it stops and what it does not.
    Security,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseNote {
    pub kind: NoteKind,
    /// One line, sentence case, no trailing period: the bold headline of the row.
    pub title: &'static str,
    /// An optional second line: what it means for the user.
    pub body: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Release {
    /// Plain `X.Y.Z`, the version of that release.
    pub version: &'static str,
    /// Empty for a maintenance release, which shows no card.
    pub notes: &'static [ReleaseNote],
}

/// The bundled release notes, newest first; the release bump adds the new entry here. Notes are
/// about what the app does for the user, 2-5 per release, English like the rest of the UI.
///
/// The native app continues Electron's version line (#36), from 0.60.0. Electron's entries describe
/// the Electron builds and are not carried over: a user coming from 0.57 sees this app's notes.
pub const CHANGELOG: &[Release] = &[
    Release {
        version: "0.64.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Terminals keep running",
                body: Some("Quit or update Manifold and keep your panes and agents running."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Your own theme",
                body: Some(
                    "A theme is a file: colours, font and corners. Saved, it shows at once.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "About a workspace",
                body: Some(
                    "A short note on a saved workspace. Claude Code reads it and keeps it current.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Claude's memory on all your devices",
                body: Some("Settings Sync carries Claude Code's memory notes. You pick which."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Sounds and status marks",
                body: Some("A chime when an agent needs you or is done. One mark per state."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Dictation types in",
                body: Some(
                    "Voice apps paste into panes and text fields on their own. Ctrl+V pastes in a pane on Windows and Linux.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "A cat in the title bar",
                body: Some("She walks, can be petted and watches your agents."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Premium on your account",
                body: Some("A gold ring on your avatar, and how long Premium runs."),
            },
        ],
    },
    Release {
        version: "0.63.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Your Manifold account, open to all",
                body: Some(
                    "Sign up with Google & co. Reset a forgotten password, or delete the account.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "MCP library",
                body: Some(
                    "Install MCP servers once, every agent gets them. Skills and plugins for Claude Code.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Port forwards",
                body: Some("Save SSH tunnels and start them with a click."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Bring to front",
                body: Some("Ctrl+Alt+1 brings Manifold forward from any app. Windows for now."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Activity",
                body: Some("Every agent and what it did, from the title bar."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "OpenCode and Codex in Pulse",
                body: Some("Their panes show working and ready, like Claude Code."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Manifold for Intel Macs",
                body: Some("One download for Apple Silicon and Intel."),
            },
        ],
    },
    Release {
        // 0.62.0 was never published: its empty, immutable release in the feed repo holds the tag.
        version: "0.62.1",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Agents can use Manifold",
                body: Some(
                    "Claude Code, OpenCode and Codex can open panes, files and folders. Most actions ask you first.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Browser pane",
                body: Some("Your local web app beside the terminal. Windows for now."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Hand off and repeat",
                body: Some("Pass a task to a fresh pane, or rerun a prompt until it is done."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "The tab follows the agent",
                body: Some("When it moves to another repository, switch or open a tab."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Choose what each device syncs",
                body: Some("Pick the areas per device in Settings."),
            },
        ],
    },
    Release {
        version: "0.61.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Manifold for Mac",
                body: Some("Apple Silicon. First start: Privacy & Security, then Open Anyway."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Claude picks up where it was",
                body: Some("After a restart, a pane continues its Claude Code session."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Compare agent lanes",
                body: Some("See what each lane changed, keep one and discard the rest."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Drop a file on a pane",
                body: Some("Its path is typed in, quoted for the shell."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "The launcher finds open panes",
                body: Some("The ones waiting for you come first."),
            },
        ],
    },
    Release {
        version: "0.60.1",
        notes: &[ReleaseNote {
            kind: NoteKind::Fix,
            title: "The title bar moves the window again",
            body: Some("Dragging it often did nothing while a pane was busy."),
        }],
    },
    Release {
        version: "0.60.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Manifold is now a native app",
                body: Some("Rebuilt without Electron, drawn on the GPU."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Your setup came along",
                body: Some(
                    "Settings, workspaces and sync carry over; the old data stays as a backup.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Smooth with many panes",
                body: Some("Resizing, zooming and search in long scrollback no longer stall."),
            },
        ],
    },
];

/// The releases to show on this launch, newest first:
///
/// - fresh install: none (a new user gets the welcome card and maybe the tour);
/// - `last_seen` absent or unparseable: this release only, never the whole history;
/// - `last_seen` older: everything in (`last_seen`, `current`];
/// - `last_seen` equal or newer: none (the same build, or a downgrade).
///
/// Releases newer than `current` (a dev build carrying the next notes) and releases without notes
/// are left out; an unparseable `current` shows nothing.
pub fn whats_new_to_show<'a>(
    changelog: &'a [Release],
    current: &str,
    last_seen: Option<&str>,
    fresh_install: bool,
) -> Vec<&'a Release> {
    let Some(current) = parse_version(current) else { return Vec::new() };
    if fresh_install {
        return Vec::new();
    }
    let last = last_seen.and_then(parse_version);
    let mut picked: Vec<(Version, &Release)> = changelog
        .iter()
        .filter_map(|r| Some((parse_version(r.version)?, r)))
        .filter(|(v, r)| !r.notes.is_empty() && *v <= current)
        .filter(|(v, _)| match last {
            Some(last) => *v > last,
            None => *v == current,
        })
        .collect();
    picked.sort_by_key(|&(v, _)| Reverse(v));
    picked.into_iter().map(|(_, r)| r).collect()
}

/// What this launch does about "What's new".
#[derive(Debug, PartialEq, Eq)]
pub struct WhatsNewLaunch<'a> {
    /// Write the running version to `ui.lastSeenVersion` now: when the card goes up, not when it
    /// is closed (a crash inside it would reopen it every launch), and also when nothing shows,
    /// so a fresh install converges instead of announcing its own build on the second launch.
    pub record: bool,
    /// The card's releases; empty = no card.
    pub show: Vec<&'a Release>,
}

/// The launch's "What's new", decided on every boot path, the tour's included. `tour_up`: the
/// tour was put up just before, which owns the screen, so no card goes up beside it. Notes it
/// holds back stay unrecorded and show on the next launch (a registration on a device that ran an
/// older build).
pub fn whats_new_on_launch<'a>(
    changelog: &'a [Release],
    current: &str,
    flags: &UiFlags,
    fresh_install: bool,
    tour_up: bool,
) -> WhatsNewLaunch<'a> {
    let last_seen = flags.last_seen_version.as_deref();
    let releases = whats_new_to_show(changelog, current, last_seen, fresh_install);
    let withholding = tour_up && !releases.is_empty();
    WhatsNewLaunch {
        record: !withholding && last_seen != Some(current),
        show: if tour_up { Vec::new() } else { releases },
    }
}

// ---- Tour ---------------------------------------------------------------------------------------

/// One key row on a tour card: alternative combos (each a list of key tokens) and what they do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TourKeys {
    pub combos: Vec<Vec<String>>,
    pub desc: String,
}

/// What a step's spotlight highlights. `SettingsNav` is inside the Settings panel, which the
/// overlay opens for that step and closes on any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TourTarget {
    /// A uniform dim with the card in the middle.
    Center,
    Tabbar,
    Pane,
    Sidebar,
    AccountButton,
    /// The title bar's Memory & Files button.
    PanelButton,
    SettingsNav,
}

/// A demonstration run once when a step is first entered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TourDemo {
    OpenTab,
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TourStep {
    pub id: &'static str,
    pub title: &'static str,
    pub body: String,
    pub keys: Vec<TourKeys>,
    pub target: TourTarget,
    pub demo: Option<TourDemo>,
}

const SPLIT_BODY: &str = "This chord just split the tab. Drag a divider to resize.";
const SPLIT_UNBOUND: &str =
    "We just split the tab (header right-click → Split). Drag a divider to resize.";

/// The tour's twelve steps. Chord labels come from the resolved bindings, the ones that fire:
/// `app_chord` gives the key tokens of an app action (`"new-tab"`, `"launcher"`, ...), `None`
/// when unbound, and its chip drops out. `pane_row` gives the Settings keymap row of a pane action
/// (`"split"`, `"focus"`, `"maximize"`, `"even"`, `"close"`); an unbound one points the reader
/// at the pane header's right-click menu instead. Each card says one short line, shorter than
/// Electron's paragraphs: the spotlight and the chips under it say the rest (#219).
pub fn tour_steps(
    app_chord: impl Fn(&str) -> Option<Vec<String>>,
    pane_row: impl Fn(&str) -> Option<TourKeys>,
) -> Vec<TourStep> {
    let app_key = |id: &str, desc: &str| -> Vec<TourKeys> {
        app_chord(id)
            .map(|c| TourKeys { combos: vec![c], desc: desc.to_owned() })
            .into_iter()
            .collect()
    };
    let fallback = |what: &str| format!(" No shortcut for {what}: right-click the header.");

    let split = pane_row("split");
    let split_body = if split.is_some() { SPLIT_BODY } else { SPLIT_UNBOUND };

    let mut arrange_body = "Jump between panes and even them out.".to_owned();
    let mut arrange_keys = Vec::new();
    for (action, what) in
        [("focus", "focusing"), ("maximize", "maximizing"), ("even", "evening out")]
    {
        match pane_row(action) {
            Some(row) => arrange_keys.push(row),
            None => arrange_body.push_str(&fallback(what)),
        }
    }
    // "Press twice" only makes sense when close-pane has a chord to press.
    match pane_row("close") {
        Some(row) => {
            arrange_keys.push(TourKeys { desc: "close a pane (press twice)".into(), ..row })
        }
        None => arrange_body.push_str(&fallback("closing")),
    }

    let step = |id, title, body: &str, keys, target| TourStep {
        id,
        title,
        body: body.to_owned(),
        keys,
        target,
        demo: None,
    };
    use TourTarget::*;
    vec![
        step(
            "welcome",
            "Welcome to Manifold",
            "Terminals and agents, side by side. A quick tour in a scratch tab.",
            vec![],
            Center,
        ),
        TourStep {
            demo: Some(TourDemo::OpenTab),
            ..step(
                "tabs",
                "Tabs",
                "We just opened a scratch tab. Tabs also line up in the sidebar.",
                [app_key("new-tab", "new tab"), app_key("close-tab", "close tab")].concat(),
                Tabbar,
            )
        },
        TourStep {
            demo: Some(TourDemo::Split),
            ..step("split", "Split into panes", split_body, split.into_iter().collect(), Pane)
        },
        step("arrange", "Arrange panes", &arrange_body, arrange_keys, Pane),
        step(
            "layout",
            "Rearrange, or take a pane with you",
            "Drag a header to swap panes. Shift-drag it out for its own window.",
            vec![],
            Pane,
        ),
        step(
            "workspaces",
            "Save workspaces",
            "Split a fresh tab and name it to save it as a workspace.",
            [app_key("home", "home screen"), app_key("sidebar", "toggle sidebar")].concat(),
            Sidebar,
        ),
        step(
            "launcher",
            "Jump anywhere",
            "One search for everything. > for actions, @ for SSH.",
            app_key("launcher", "launcher"),
            Center,
        ),
        step(
            "git",
            "Git, in the pane header",
            "The header shows a repo's branch. Click it for branches and worktrees.",
            vec![],
            Pane,
        ),
        step(
            "agents",
            "Agents at a glance",
            "Each pane can run its own Claude account. Pulse shows who needs you.",
            vec![],
            Pane,
        ),
        step(
            "panels",
            "Memory & Files",
            "Claude's memory notes and a file editor, behind this button.",
            app_key("side-panel", "Memory & Files panel"),
            PanelButton,
        ),
        step(
            "settings",
            "Make it yours",
            "Themes, shells, keys, Claude accounts and SSH hosts.",
            app_key("settings", "open settings"),
            SettingsNav,
        ),
        step(
            "finish",
            "That’s the tour!",
            "Replay it anytime in Settings › Updates & help.",
            vec![],
            AccountButton,
        ),
    ]
}

/// The tour's steps for the chords in force (Electron's `buildTourSteps`): an app action's chip is
/// its bound chord, a pane step's row is the Settings keymap row.
pub fn tour_steps_for(bindings: &ResolvedBindings) -> Vec<TourStep> {
    let rows = pane_keymap_rows(bindings);
    let app_chord = |id: &str| {
        let chord = bindings.chord(Action::from_id(id)?)?;
        Some(chord_tokens(chord).into_iter().map(str::to_owned).collect())
    };
    let pane_row = |action: &str| {
        let want = match action {
            "split" => PaneRow::Split,
            "focus" => PaneRow::Focus,
            "maximize" => PaneRow::Maximize,
            "even" => PaneRow::Even,
            "close" => PaneRow::Close,
            _ => return None,
        };
        let row = rows.iter().find(|r| r.row == want)?;
        Some(TourKeys { combos: row.combos.clone(), desc: row.desc.to_owned() })
    };
    tour_steps(app_chord, pane_row)
}

// ---- Secure storage -----------------------------------------------------------------------------

/// What to tell the user when this machine has no OS keystore. Refusing to store a secret then is
/// deliberate and old (no cleartext fallback, ever); the notice says so once, so stay-signed-in
/// that never sticks, sync that stores nothing and a password that will not save do not each read
/// as their own bug.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecureStorageNotice {
    /// The one line on screen; the rest goes on its ⓘ.
    pub line: &'static str,
    /// Names the three degraded features, and that the refusal is on purpose.
    pub summary: &'static str,
    /// What the user can do; empty when there is no honest instruction for the platform.
    pub action: &'static str,
}

const SECURE_STORAGE_SUMMARY: &str = "This system has no secure storage available, so Manifold \
     will not remember your sign-in, cannot sync settings, and cannot save SSH passwords or API \
     keys. It refuses to store them in the clear instead.";

/// The notice, or `None` when a keystore is there, which is the normal case everywhere, a Linux
/// desktop with a running keyring included. `available` is asked of the keystore, never guessed
/// from the platform; `os` is `std::env::consts::OS`.
pub fn secure_storage_notice(available: bool, os: &str) -> Option<SecureStorageNotice> {
    if available {
        return None;
    }
    let action = match os {
        // Named packages, because "install a keyring" is nothing a user can act on. A desktop
        // session is what starts them, which is why a bare SSH or headless run has none.
        "linux" => {
            "Linux needs a keyring service: install and run GNOME Keyring (gnome-keyring) or \
             KWallet (kwalletmanager), then start Manifold from a desktop session. Most desktop \
             installs already have one; a minimal, headless or SSH session usually does not."
        }
        "macos" => {
            "macOS provides this through the Keychain. Check that the login keychain is unlocked."
        }
        "windows" => {
            "Windows provides this through DPAPI, which normally needs no setup. A sign-out and \
             back in often restores it."
        }
        _ => "",
    };
    let line = "No secure storage: sign-in, sync and saved passwords are off";
    Some(SecureStorageNotice { line, summary: SECURE_STORAGE_SUMMARY, action })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ---- welcome and tour ----

    fn flags(ui: Value) -> UiFlags {
        UiFlags::from_ui(&ui)
    }

    #[test]
    fn ui_flags_read_only_a_real_true() {
        assert_eq!(flags(json!({})), UiFlags::default());
        let f = flags(json!({"welcomeSeen": true, "tourDone": true, "lastSeenVersion": "0.47.0"}));
        assert!(f.welcome_seen && f.tour_done);
        assert_eq!(f.last_seen_version.as_deref(), Some("0.47.0"));
        let f = flags(json!({"welcomeSeen": "yes", "tourDone": 1, "lastSeenVersion": 47}));
        assert_eq!(f, UiFlags::default());
        assert_eq!(flags(json!("broken")), UiFlags::default());
    }

    #[test]
    fn the_welcome_card_is_for_a_signed_out_device_that_never_saw_it() {
        let fresh = UiFlags::default();
        let seen = flags(json!({"welcomeSeen": true}));
        assert!(shows_welcome_card(false, &fresh));
        assert!(!shows_welcome_card(false, &seen));
        assert!(!shows_welcome_card(true, &fresh));
    }

    #[test]
    fn the_tour_is_for_a_new_user_only_and_only_once() {
        use WelcomeResult::*;
        let new = UiFlags::default();
        assert!(starts_tour(Registered, false, &new));
        assert!(starts_tour(Registered, true, &new));
        assert!(starts_tour(Guest, true, &new));
        // An update into this build, signed out: used the app before.
        assert!(!starts_tour(Guest, false, &new));
        assert!(!starts_tour(SignedIn, true, &new));
        // A second account registered on this device later stays quiet.
        assert!(!starts_tour(Registered, true, &flags(json!({"tourDone": true}))));
    }

    // ---- what's new ----

    const NOTE: &[ReleaseNote] =
        &[ReleaseNote { kind: NoteKind::Feature, title: "note", body: None }];

    const fn rel(version: &'static str) -> Release {
        Release { version, notes: NOTE }
    }

    const LOG: &[Release] = &[rel("0.47.0"), rel("0.46.1"), rel("0.46.0"), rel("0.45.0")];

    fn shown(log: &[Release], current: &str, last: Option<&str>, fresh: bool) -> Vec<&'static str> {
        whats_new_to_show(log, current, last, fresh).iter().map(|r| r.version).collect()
    }

    fn v(s: &str) -> Version {
        parse_version(s).unwrap()
    }

    #[test]
    fn parses_strict_x_y_z() {
        assert_eq!(parse_version("1.2.3"), Some(Version { major: 1, minor: 2, patch: 3 }));
        assert_eq!(parse_version(" 0.46.0\n"), Some(Version { major: 0, minor: 46, patch: 0 }));
        assert_eq!(parse_version("\u{feff}0.46.0\u{a0}"), Some(v("0.46.0")));
        for bad in ["", "1.2", "1.2.3.4", "v1.2.3", "1.2.3-beta.1", "banana", "1.2.x", "-1.2.3"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert_eq!(parse_version("1..3"), None);
        assert_eq!(parse_version("1.2.+3"), None);
    }

    #[test]
    fn compares_numerically_field_by_field() {
        assert!(v("0.10.0") > v("0.9.0"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.46.1") > v("0.46.0"));
        assert_eq!(v("0.46.0"), v("0.046.0"));
        let mut sorted = ["0.9.0", "0.46.0", "0.10.2", "1.0.0"].map(v);
        sorted.sort();
        assert_eq!(sorted, ["0.9.0", "0.10.2", "0.46.0", "1.0.0"].map(v));
    }

    #[test]
    fn a_fresh_install_gets_no_notes() {
        assert!(shown(LOG, "0.47.0", None, true).is_empty());
        assert!(shown(LOG, "0.47.0", Some("0.45.0"), true).is_empty());
    }

    #[test]
    fn a_jump_shows_everything_since_newest_first() {
        assert_eq!(shown(LOG, "0.47.0", Some("0.45.0"), false), ["0.47.0", "0.46.1", "0.46.0"]);
        assert_eq!(shown(LOG, "0.47.0", Some("0.46.1"), false), ["0.47.0"]);
        assert!(shown(LOG, "0.47.0", Some("0.47.0"), false).is_empty());
        assert!(shown(LOG, "0.46.0", Some("0.47.0"), false).is_empty(), "a downgrade");
    }

    #[test]
    fn an_unknown_last_version_shows_this_release_only() {
        assert_eq!(shown(LOG, "0.46.1", None, false), ["0.46.1"]);
        assert_eq!(shown(LOG, "0.46.1", Some("banana"), false), ["0.46.1"]);
    }

    #[test]
    fn nothing_past_the_running_build_or_without_a_version() {
        assert!(shown(LOG, "dev", Some("0.45.0"), false).is_empty());
        assert_eq!(shown(LOG, "0.46.0", Some("0.45.0"), false), ["0.46.0"]);
        let log = [rel("not-a-version"), rel("0.47.0")];
        assert_eq!(shown(&log, "0.47.0", Some("0.46.0"), false), ["0.47.0"]);
        let log = [rel("0.46.0"), rel("0.47.0"), rel("0.46.1")];
        assert_eq!(shown(&log, "0.47.0", Some("0.45.0"), false), ["0.47.0", "0.46.1", "0.46.0"]);
        assert!(shown(&[], "0.47.0", Some("0.45.0"), false).is_empty());
    }

    #[test]
    fn a_maintenance_release_shows_no_card() {
        let quiet = Release { version: "0.47.0", notes: &[] };
        assert_eq!(shown(&[quiet, rel("0.46.0")], "0.47.0", Some("0.45.0"), false), ["0.46.0"]);
        let all_quiet = [quiet, Release { version: "0.46.0", notes: &[] }];
        assert!(shown(&all_quiet, "0.47.0", Some("0.45.0"), false).is_empty());
    }

    #[test]
    fn the_launch_records_the_version_unless_the_tour_holds_notes_back() {
        let at = |last: &str| flags(json!({ "lastSeenVersion": last }));
        // An update: the card goes up and the version is recorded at once.
        let launch = whats_new_on_launch(LOG, "0.47.0", &at("0.46.1"), false, false);
        assert!(launch.record);
        assert_eq!(launch.show, [&LOG[0]]);
        // A fresh install shows nothing but records, so the second launch stays quiet.
        let launch = whats_new_on_launch(LOG, "0.47.0", &UiFlags::default(), true, true);
        assert_eq!(launch, WhatsNewLaunch { record: true, show: vec![] });
        // The tour is up and notes are pending: nothing shows, nothing is recorded.
        let launch = whats_new_on_launch(LOG, "0.47.0", &at("0.46.1"), false, true);
        assert_eq!(launch, WhatsNewLaunch { record: false, show: vec![] });
        // Same version: nothing to write again.
        assert!(!whats_new_on_launch(LOG, "0.47.0", &at("0.47.0"), false, false).record);
        // An unparseable running version still converges.
        assert!(whats_new_on_launch(LOG, "dev", &at("0.47.0"), false, false).record);
    }

    #[test]
    fn the_changelog_keeps_its_shape() {
        let versions: Vec<Version> = CHANGELOG.iter().map(|r| v(r.version)).collect();
        assert!(versions.windows(2).all(|w| w[0] > w[1]), "newest first, no version twice");
        for note in CHANGELOG.iter().flat_map(|r| r.notes) {
            assert!(!note.title.trim().is_empty());
            // The card shows the title as one line; a paragraph belongs in `body`.
            assert!(note.title.encode_utf16().count() <= 70, "{} is too long", note.title);
            assert!(note.body.is_none_or(|b| !b.trim().is_empty()), "{}: empty body", note.title);
        }
    }

    // ---- tour ----

    fn tokens(s: &str) -> Vec<String> {
        s.split('+').map(str::to_owned).collect()
    }

    /// The Windows defaults with the Alt pane modifier, as Electron's resolved bindings give them.
    fn app_default(id: &str) -> Option<Vec<String>> {
        let chord = match id {
            "new-tab" => "Ctrl+T",
            "close-tab" => "Ctrl+W",
            "home" => "Ctrl+Shift+H",
            "sidebar" => "Ctrl+B",
            "launcher" => "Ctrl+K",
            "side-panel" => "Ctrl+J",
            "settings" => "Ctrl+,",
            _ => return None,
        };
        Some(tokens(chord))
    }

    fn pane_default(action: &str) -> Option<TourKeys> {
        let (combos, desc) = match action {
            "split" => (vec![tokens("Alt+S"), tokens("Alt+E")], "split right / down"),
            "focus" => (vec![tokens("Alt+←↑↓→")], "focus pane"),
            "maximize" => (vec![tokens("Alt+Enter")], "maximize"),
            "even" => (vec![tokens("Alt+G")], "even out"),
            "close" => (vec![tokens("Alt+W")], "close pane"),
            _ => return None,
        };
        Some(TourKeys { combos, desc: desc.into() })
    }

    fn by_id(steps: &[TourStep], id: &str) -> TourStep {
        steps.iter().find(|s| s.id == id).unwrap().clone()
    }

    #[test]
    fn twelve_steps_in_order_short_enough_for_the_card() {
        let steps = tour_steps(app_default, pane_default);
        let ids: Vec<_> = steps.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            [
                "welcome",
                "tabs",
                "split",
                "arrange",
                "layout",
                "workspaces",
                "launcher",
                "git",
                "agents",
                "panels",
                "settings",
                "finish"
            ]
        );
        // The mouse-driven steps and the bookends teach no chord; every other step does one.
        let no_keys = ["welcome", "layout", "git", "agents", "finish"];
        for s in &steps {
            assert!(!s.title.is_empty() && !s.body.is_empty());
            // One short line, two at most on the 360 px card: the user found Electron's ~200
            // characters a wall of text (#219).
            assert!(s.body.encode_utf16().count() <= 70, "{} body is too long", s.id);
            assert_eq!(s.keys.is_empty(), no_keys.contains(&s.id), "{}", s.id);
        }
    }

    #[test]
    fn the_layout_and_git_steps_name_what_they_teach() {
        let steps = tour_steps(app_default, pane_default);
        let layout = by_id(&steps, "layout");
        for term in ["swap", "Shift-drag", "own window"] {
            assert!(layout.body.contains(term), "{term}");
        }
        let git = by_id(&steps, "git");
        for term in ["branch", "worktrees"] {
            assert!(git.body.contains(term), "{term}");
        }
        assert!(!by_id(&steps, "settings").body.contains("Knowledge"));
    }

    #[test]
    fn chips_come_from_the_bindings() {
        let steps = tour_steps(app_default, pane_default);
        assert_eq!(by_id(&steps, "tabs").keys[0].combos, [tokens("Ctrl+T")]);
        assert_eq!(by_id(&steps, "tabs").keys[1].desc, "close tab");
        assert_eq!(by_id(&steps, "workspaces").keys[0].combos, [tokens("Ctrl+Shift+H")]);
        assert_eq!(by_id(&steps, "panels").keys[0].combos, [tokens("Ctrl+J")]);
        assert_eq!(by_id(&steps, "split").keys[0].combos, [tokens("Alt+S"), tokens("Alt+E")]);
        let arrange = by_id(&steps, "arrange");
        assert!(arrange.keys.iter().any(|k| k.combos[0].contains(&"←↑↓→".to_owned())));
        assert_eq!(arrange.keys.last().unwrap().desc, "close a pane (press twice)");
    }

    #[test]
    fn demos_and_targets() {
        use TourTarget::*;
        let steps = tour_steps(app_default, pane_default);
        let demos: Vec<_> = steps.iter().filter_map(|s| Some((s.id, s.demo?))).collect();
        assert_eq!(demos, [("tabs", TourDemo::OpenTab), ("split", TourDemo::Split)]);
        let targets: Vec<_> = steps.iter().map(|s| s.target).collect();
        assert_eq!(
            targets,
            [
                Center,
                Tabbar,
                Pane,
                Pane,
                Pane,
                Sidebar,
                Center,
                Pane,
                Pane,
                PanelButton,
                SettingsNav,
                AccountButton
            ]
        );
    }

    #[test]
    fn an_unbound_chord_drops_its_chip_or_points_at_the_menu() {
        let unbound = |gone: &'static str| move |a: &str| pane_default(a).filter(|_| a != gone);
        let steps = tour_steps(app_default, unbound("split"));
        let split = by_id(&steps, "split");
        assert!(split.keys.is_empty());
        // No "this chord" when there is none to point at.
        assert_eq!(split.body, SPLIT_UNBOUND);
        assert!(by_id(&tour_steps(app_default, pane_default), "split").body.contains("chord"));

        let arrange = by_id(&tour_steps(app_default, unbound("close")), "arrange");
        assert_eq!(
            arrange.body,
            "Jump between panes and even them out. No shortcut for closing: right-click the header."
        );
        assert_eq!(arrange.keys.len(), 3);

        // An unbound app chord just drops out of its row.
        let no_close = |id: &str| app_default(id).filter(|_| id != "close-tab");
        let tabs = by_id(&tour_steps(no_close, pane_default), "tabs");
        assert_eq!(tabs.keys.len(), 1);
        assert_eq!(tabs.keys[0].desc, "new tab");
    }

    /// The chips are the chords in force: the defaults, and an override in their place.
    #[test]
    fn the_tour_shows_the_chords_that_fire() {
        use crate::keybindings::{PaneModifier, resolve_bindings};
        let defaults = tour_steps_for(&resolve_bindings(false, true, PaneModifier::Alt, None));
        let tabs = by_id(&defaults, "tabs");
        assert_eq!(tabs.keys[0].combos, [tokens("Ctrl+T")]);
        assert_eq!(by_id(&defaults, "launcher").keys[0].combos, [tokens("Ctrl+K")]);
        let split = by_id(&defaults, "split").keys;
        assert_eq!(split[0].combos, [tokens("Alt+S"), tokens("Alt+E")]);
        assert_eq!(by_id(&defaults, "arrange").keys.len(), 4);

        let own = json!({"new-tab": "Ctrl+Shift+N", "split-row": null, "split-col": null});
        let steps = tour_steps_for(&resolve_bindings(false, true, PaneModifier::Alt, Some(&own)));
        assert_eq!(by_id(&steps, "tabs").keys[0].combos, [tokens("Ctrl+Shift+N")]);
        assert!(by_id(&steps, "split").keys.is_empty());
        assert!(by_id(&steps, "split").body.contains("header right-click → Split"));
    }

    // ---- secure storage ----

    #[test]
    fn says_nothing_when_a_keystore_is_there() {
        for os in ["windows", "macos", "linux"] {
            assert_eq!(secure_storage_notice(true, os), None);
        }
    }

    #[test]
    fn names_what_degrades_and_why_on_every_platform() {
        for os in ["windows", "macos", "linux", "freebsd"] {
            let n = secure_storage_notice(false, os).unwrap();
            for term in ["sign-in", "sync", "SSH passwords", "API keys", "refuses to store them"] {
                assert!(n.summary.contains(term), "{os}: {term}");
            }
            // #612: on screen a single short line; the rest is on its ⓘ.
            assert!(n.line.len() < 70 && !n.line.contains('\n'), "{os}: {}", n.line);
        }
        let linux = secure_storage_notice(false, "linux").unwrap().action;
        assert!(linux.contains("gnome-keyring") && linux.contains("KWallet"));
        assert!(linux.contains("desktop session"));
        let mac = secure_storage_notice(false, "macos").unwrap().action;
        let win = secure_storage_notice(false, "windows").unwrap().action;
        assert!(mac.contains("Keychain") && !mac.contains("gnome-keyring"));
        assert!(win.contains("DPAPI") && !win.contains("gnome-keyring"));
        assert_eq!(secure_storage_notice(false, "freebsd").unwrap().action, "");
    }
}
