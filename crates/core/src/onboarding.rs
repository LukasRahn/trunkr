//! Onboarding's UI-free half: the release notes a launch has news of, and the keystore notice. A
//! first start has no news: it comes up with the introduction ([`crate::first_steps`]).
//!
//! The one flag of it is the config's `ui.lastSeenVersion`. `ui` does not ride sync, so two devices on
//! different versions never overwrite each other's.

use crate::js::js_space;
use serde_json::Value;
use std::cmp::Reverse;

/// Where bug reports go since the in-app form was removed (#865): the community Discord, whose
/// `/bug` command turns a report into an issue. A permanent invite, so no shipped build points at
/// an expired one.
pub const COMMUNITY_DISCORD_URL: &str = "https://discord.gg/cM8n5sAYU3";

/// What the config's `ui` holds of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiFlags {
    /// The version this device last recorded for "What's new"; `None` for a build before it.
    pub last_seen_version: Option<String>,
}

impl UiFlags {
    pub fn from_ui(ui: &Value) -> UiFlags {
        UiFlags {
            last_seen_version: ui.get("lastSeenVersion").and_then(Value::as_str).map(str::to_owned),
        }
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

/// The bundled release notes, newest first; the release bump adds the new entry here. A note with a
/// picture in the app's `whats_new` has a page of its own there: the big things, and only those. Notes are
/// about what the app does for the user, 2-5 per release (0.70.0 has more, as the first one under
/// the app's name), English like the rest of the UI. Plain texts only: `ci/installer/changelog.mjs`
/// reads them from this source for the release page, so a key that is another on a Mac is named twice.
///
/// The versions go on from the app before this one, whose own notes are not carried over: the list
/// starts with 0.60.0.
pub const CHANGELOG: &[Release] = &[
    Release {
        version: "0.75.2",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Every agent and every terminal at a glance",
                body: Some(
                    "Overview, beside the search. Or press Ctrl+Shift+O, on a Mac Shift+Cmd+O.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Your agents work on while Trunkr is closed or updates",
                body: Some("The next start shows what they did in a chat, and what they ask."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Home says who needs you",
                body: Some(
                    "Answer a chat right there. Below it is your day: who worked when, and what waited for you.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Pages your agents make stay beside the chat",
                body: Some("They keep their versions. Point at a part to leave the agent a note."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "The search finds files, words in them and earlier conversations",
                body: Some(
                    "Ctrl+K for names, Ctrl+Shift+F for what is in the files. On a Mac Cmd+K and Shift+Cmd+F.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Everything a branch changed, in one scroll",
                body: Some(
                    "Git › All of this branch. Tick off what you have looked at, and leave notes on lines.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "A pull request's description and comments show in Git",
                body: Some(
                    "Click a comment's file name to see its line. Send to agent puts it into the prompt.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Files shows pictures, and Markdown as it reads",
                body: Some(
                    "What you delete on this computer goes to the recycle bin or Trash, with Undo.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Unsaved text outlives a crash",
                body: Some("The next start offers it again."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "What waits for a limit or a summary outlives a restart",
                body: Some(
                    "A text you queued goes out at the reset, and the other agent still takes over.",
                ),
            },
        ],
    },
    Release {
        version: "0.74.3",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Just start: an agent or a terminal without a project",
                body: Some(
                    "Ctrl+Shift+N, on a Mac Shift+Cmd+N. Make it a project later, whenever you like.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "After a restart or a crash your agents go on by themselves",
                body: Some(
                    "Each in its own conversation. What you had not sent in a chat is there too.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Twelve new themes, each for day and night",
                body: Some(
                    "Settings › Appearance. Yours stays as it is, and a pair can follow your system.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "See and discuss what a turn changed, right in the chat",
                body: Some(
                    "In a chat, click the files at a turn's end or press Ctrl+D. Notes on lines go to \
                     the agent.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "A worktree that is ready to work in, and tidied up after the merge",
                body: Some("Its files and its install command come along. Finish has one Undo."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "At a plan's limit an agent can go on when it resets",
                body: Some(
                    "One click under its pane. The ring at the sidebar's foot shows all accounts.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "A repository renamed on GitHub: the folder here can follow",
                body: Some("Address, folder and worktrees go along, and the agents go on."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Find an earlier conversation, or go on with another agent",
                body: Some(
                    "Both are in Ctrl+K, on a Mac Cmd+K. The new agent reads how far the old one came.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Terminals: prompts on the scroll bar, a right-click menu, your font",
                body: Some(
                    "A right-click can paste too: Settings › Terminal. Alt (on a Mac Cmd) and 1 to 9 go \
                     to a tab.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Messages have a new look, and several lie in one pile",
                body: Some("What each is about shows at a glance. Point at the pile and it opens."),
            },
        ],
    },
    Release {
        version: "0.73.1",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Agents can show as a chat instead of a terminal",
                body: Some(
                    "Their questions, plans and pictures in one place. The terminal stays a click away.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "An agent can show a page in its chat: a chart, a table, a mockup",
                body: Some("A click opens it beside the chat, or in your browser."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Themes are picked by their picture",
                body: Some("Settings shows each one as a small window, your own ones too."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "The way back to any prompt of a long chat",
                body: Some("Point at the scroll bar: your prompts show, and typing finds one."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "A server that does not answer no longer holds the window up",
                body: Some("Its panes and projects open at once, the rest goes on."),
            },
            ReleaseNote {
                kind: NoteKind::Fix,
                title: "Unsaved text is offered again after a sign-out or a restart",
                body: Some("In Files, notes and SFTP. A save that breaks off leaves no half file."),
            },
            ReleaseNote {
                kind: NoteKind::Fix,
                title: "Settings Sync keeps every entry when the server loses its copy",
                body: Some("Also after a device's own settings file was damaged."),
            },
        ],
    },
    Release {
        version: "0.72.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Fix,
                title: "Removing a worktree keeps the folders it links to",
                body: Some("On Windows the files in such a folder were deleted with it."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "First steps on a new computer",
                body: Some(
                    "A few short pages and a tour of the window. They stay in the account menu.",
                ),
            },
        ],
    },
    Release {
        version: "0.71.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "The Library shows pictures and topics",
                body: Some("Every server, skill and plugin says in a few words what it does."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Drag a tab into the panes, and a pane back up to the tabs",
                body: Some("It goes where you drop it."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Closing a pane or a tab always asks first",
                body: Some("The question stands in the pane itself. Undo still brings it back."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "The window opens as you left it",
                body: Some("Its size and its place, on each device."),
            },
            ReleaseNote {
                kind: NoteKind::Fix,
                title: "A chat with Claude Code widens with its pane",
                body: Some("What was said before does too, in chats started from now on."),
            },
        ],
    },
    Release {
        version: "0.70.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Manifold is now called Trunkr",
                body: Some(
                    "Your settings, workspaces and logins came along. A workspace is a project now.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Projects and their worktrees",
                body: Some(
                    "Each project lists its git worktrees, with their agents and terminals.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Git beside the panes",
                body: Some(
                    "Changes, commits, history and pull requests, in the panel on the right.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Any site in a browser pane",
                body: Some("Pick an element of the page and send it to an agent."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Several accounts per agent",
                body: Some("At a limit an agent goes on under the next account that has room."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "One Library for your agents",
                body: Some("MCP servers, skills and plugins, and which project gets them."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Agents on servers",
                body: Some(
                    "A project can be a folder on a server. Its agents run there, over SSH.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Project notes",
                body: Some(
                    "Say once what a project is about. Claude Code and OpenCode start with it.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Gone: agent lanes, repeating a prompt, pane colours",
                body: Some("The bell in the title bar took the place of Activity."),
            },
        ],
    },
    Release {
        version: "0.63.0",
        notes: &[
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Your Trunkr account, open to all",
                body: Some(
                    "Sign up with Google & co. Reset a forgotten password, or delete the account.",
                ),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Library",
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
                body: Some("Ctrl+Alt+1 brings Trunkr forward from any app. Windows for now."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "OpenCode and Codex show their state",
                body: Some("Working and ready in their panes, like Claude Code."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Trunkr for Intel Macs",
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
                title: "Agents can use Trunkr",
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
                title: "Hand off",
                body: Some("Pass a task to a fresh pane, with a brief of where it stands."),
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
                title: "Trunkr for Mac",
                body: Some("Apple Silicon. First start: Privacy & Security, then Open Anyway."),
            },
            ReleaseNote {
                kind: NoteKind::Feature,
                title: "Claude picks up where it was",
                body: Some("After a restart, a pane continues its Claude Code session."),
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
                title: "Trunkr is now a native app",
                body: Some("Rebuilt without Electron, drawn on the GPU."),
            },
            ReleaseNote {
                kind: NoteKind::Improvement,
                title: "Your setup came along",
                body: Some(
                    "Settings, projects and sync carry over; the old data stays as a backup.",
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
/// - fresh install: none (nothing is new to a new user);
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

/// The most pages "What's new" has.
pub const MOST_PAGES: usize = 6;

/// What "What's new" shows of some releases.
#[derive(Debug, PartialEq, Eq)]
pub struct News<'a> {
    /// A page each.
    pub pages: Vec<&'a ReleaseNote>,
    /// The others, by version: one list, after the pages.
    pub rest: Vec<(&'a str, Vec<&'a ReleaseNote>)>,
}

/// The notes of `releases`, which are the newest first: those `pictured` names have a page, as far
/// as there are any left, and nothing is said twice.
pub fn news<'a>(releases: &[&'a Release], pictured: impl Fn(&ReleaseNote) -> bool) -> News<'a> {
    let (mut pages, mut rest) = (Vec::new(), Vec::new());
    for release in releases {
        let mut others = Vec::new();
        for note in release.notes {
            if pages.len() < MOST_PAGES && pictured(note) {
                pages.push(note);
            } else {
                others.push(note);
            }
        }
        if !others.is_empty() {
            rest.push((release.version, others));
        }
    }
    News { pages, rest }
}

/// What this launch does about "What's new".
#[derive(Debug, PartialEq, Eq)]
pub struct WhatsNewLaunch<'a> {
    /// Write the running version to `ui.lastSeenVersion` now: when the message comes, not when it
    /// goes or its dialog is closed, and also when there is none, so a fresh install converges
    /// instead of announcing its own build on the second launch.
    pub record: bool,
    /// The releases it is about; empty = no message.
    pub show: Vec<&'a Release>,
}

/// The launch's "What's new", decided on every start.
pub fn whats_new_on_launch<'a>(
    changelog: &'a [Release],
    current: &str,
    flags: &UiFlags,
    fresh_install: bool,
) -> WhatsNewLaunch<'a> {
    let last_seen = flags.last_seen_version.as_deref();
    WhatsNewLaunch {
        record: last_seen != Some(current),
        show: whats_new_to_show(changelog, current, last_seen, fresh_install),
    }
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

const SECURE_STORAGE_SUMMARY: &str = "This system has no secure storage available, so Trunkr \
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
             KWallet (kwalletmanager), then start Trunkr from a desktop session. Most desktop \
             installs already have one; a minimal, headless or SSH session usually does not. If \
             you closed the keyring's question, start Trunkr again: it asks once per start."
        }
        "macos" => {
            "macOS provides this through the Keychain. Check that the login keychain is unlocked. \
             If you refused its question, start Trunkr again: it asks once per start."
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

    fn flags(ui: Value) -> UiFlags {
        UiFlags::from_ui(&ui)
    }

    #[test]
    fn only_a_version_is_read() {
        assert_eq!(flags(json!({})), UiFlags::default());
        let f = flags(json!({"welcomeSeen": true, "tourDone": true, "lastSeenVersion": "0.47.0"}));
        assert_eq!(f.last_seen_version.as_deref(), Some("0.47.0"));
        assert_eq!(flags(json!({"lastSeenVersion": 47})), UiFlags::default());
        assert_eq!(flags(json!("broken")), UiFlags::default());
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
    fn a_maintenance_release_is_no_news() {
        let quiet = Release { version: "0.47.0", notes: &[] };
        assert_eq!(shown(&[quiet, rel("0.46.0")], "0.47.0", Some("0.45.0"), false), ["0.46.0"]);
        let all_quiet = [quiet, Release { version: "0.46.0", notes: &[] }];
        assert!(shown(&all_quiet, "0.47.0", Some("0.45.0"), false).is_empty());
    }

    #[test]
    fn the_launch_records_the_version_it_says() {
        let at = |last: &str| flags(json!({ "lastSeenVersion": last }));
        // An update: the message comes and the version is recorded at once.
        let launch = whats_new_on_launch(LOG, "0.47.0", &at("0.46.1"), false);
        assert_eq!(launch, WhatsNewLaunch { record: true, show: vec![&LOG[0]] });
        // A fresh install shows nothing but records, so the second launch stays quiet.
        let launch = whats_new_on_launch(LOG, "0.47.0", &UiFlags::default(), true);
        assert_eq!(launch, WhatsNewLaunch { record: true, show: vec![] });
        // Same version: nothing to write again.
        assert!(!whats_new_on_launch(LOG, "0.47.0", &at("0.47.0"), false).record);
        // An unparseable running version still converges.
        assert!(whats_new_on_launch(LOG, "dev", &at("0.47.0"), false).record);
    }

    #[test]
    fn the_changelog_keeps_its_shape() {
        let versions: Vec<Version> = CHANGELOG.iter().map(|r| v(r.version)).collect();
        assert!(versions.windows(2).all(|w| w[0] > w[1]), "newest first, no version twice");
        for note in CHANGELOG.iter().flat_map(|r| r.notes) {
            assert!(!note.title.trim().is_empty());
            // The dialog shows the title as one line; a paragraph belongs in `body`.
            assert!(note.title.encode_utf16().count() <= 70, "{} is too long", note.title);
            assert!(note.body.is_none_or(|b| !b.trim().is_empty()), "{}: empty body", note.title);
        }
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
        // A question refused once is not asked again in the same run.
        for (action, asks) in [(linux, true), (mac, true), (win, false)] {
            assert_eq!(action.contains("start Trunkr again"), asks);
        }
        assert_eq!(secure_storage_notice(false, "freebsd").unwrap().action, "");
    }

    /// WHEN notes have pictures THEN they are the pages, the newest first and no more than there are
    /// pages for; every other note is in the list, under its version, and nothing is lost or twice.
    #[test]
    fn big_notes_are_pages_and_the_rest_is_a_list() {
        const fn note(title: &'static str) -> ReleaseNote {
            ReleaseNote { kind: NoteKind::Feature, title, body: None }
        }
        const MANY: &[ReleaseNote] = &[note("big"); MOST_PAGES];
        const TWO: &[ReleaseNote] = &[note("small"), note("big")];
        let new = Release { version: "0.9.0", notes: TWO };
        let quiet = Release { version: "0.8.0", notes: &MANY[..1] };
        let old = Release { version: "0.7.0", notes: MANY };
        let shown = news(&[&new, &quiet, &old], |note| note.title == "big");
        assert_eq!(shown.pages.len(), MOST_PAGES);
        assert_eq!(shown.pages[0], &new.notes[1]);
        let rest: Vec<_> = shown.rest.iter().map(|(v, notes)| (*v, notes.len())).collect();
        assert_eq!(rest, [("0.9.0", 1), ("0.7.0", 2)]);
        assert_eq!(news(&[&quiet], |_| false).pages.len(), 0);
    }
}
