//! Build-time feature flags (Electron's `shared/feature-flags.ts`): constants a human flips at
//! release time, not user settings and not config. A flag here is not `On` for exactly one
//! reason: the feature is not ready. Nothing reads one from disk or from the network: flipping one
//! is a commit.
//!
//! Three states, because "not ready to ship" and "not ready to run" are different questions:
//! - `On`: everyone gets it.
//! - `Off`: nobody does, not even a dev run.
//! - `Dev`: live in a debug build, absent from a release build. A release build is what ships,
//!   so this is Electron's `app.isPackaged`, and the same single anchor as the other dev-only
//!   switches here (`Endpoint::resolve`, `MANIFOLD_DISCORD_IPC`): no variable a shipped binary can
//!   be handed changes what it shows.
//!
//! The native app carries only the flags of features it has ported (#37). A feature that is `Dev`
//! in Electron comes over as `Dev`: it reaches a user once it was tried here.

use std::sync::atomic::{AtomicU8, Ordering};

/// See the three states above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagState {
    On,
    Off,
    Dev,
}

impl FlagState {
    /// Whether the feature runs in a build that is `packaged` (a release build) or not.
    pub const fn enabled(self, packaged: bool) -> bool {
        match self {
            FlagState::On => true,
            FlagState::Dev => !packaged,
            FlagState::Off => false,
        }
    }
}

/// The browser pane (Electron #1226): a pane that shows a local web page (localhost, 127.0.0.0/8,
/// [::1]) or a short-video feed (#296) in an isolated WebView2 instead of a terminal: address bar, back, forward, reload and a
/// responsive preview (`manifold_core::browser_pane`). At most four at once, never in a torn-off
/// window; Windows only for now.
///
/// `On` since #478 (its page is a native
/// window under the app's own drawing, whose placement only an eye can check). Gated at the ways
/// in: the picker's "Browser pane" and the pane menu's. Without it no page is ever made; a leaf a
/// session or a sync brings with `browser` shows "Browser pane unavailable" and never a shell.
/// Off Windows `Flags::resolve` keeps it off (#487): no page can open there yet, so no way in shows.
pub const BROWSER_PANE: FlagState = FlagState::On;

/// The agent pane (#360, `manifold_acp`): a pane that runs a coding agent over ACP (the Agent
/// Client Protocol) and draws its conversation (messages, thoughts, tool calls, the plan, its
/// permission requests) instead of a terminal.
///
/// `Dev`: a new kind of pane that starts a program of the user's (an agent on `PATH`), seen by
/// nobody yet. Gated at the one way in: the picker's "Agent pane". Without it no agent is ever
/// started; a leaf a session or a sync brings with `acp` shows "Agent pane unavailable" and never
/// a shell.
pub const ACP_PANE: FlagState = FlagState::Dev;

/// Port forward profiles (#387, `manifold_core::port_forward`): "Port forwards" in the title
/// bar, its window, and the restore at start. `On` since 2026-11-17. Without it no forward ever starts; the stored profiles sync along untouched.
pub const PORT_FORWARDS: FlagState = FlagState::On;

/// Tools for the agent in a pane (#401, `manifold_core::agent_tools`): an MCP server Claude Code
/// loads as a plugin in Manifold's panes only (`CLAUDE_CODE_PLUGIN_DIRS`; OpenCode through
/// `OPENCODE_CONFIG_CONTENT`, #445), through which the agent asks the app for things (open a
/// folder in a tab). `On` since #478. Gated at both ends: the launcher names the plugin and gives
/// a pane its token only under it, and the helper starts no server without it. Off, a pane gets
/// no tools and loses a parent Manifold's.
pub const AGENT_TOOLS: FlagState = FlagState::On;

/// The smoke-test list (#400, `manifold_core::smoke_checks`): the agents' `add_smoke_check` tool
/// and the list from the title bar, where the user marks a check Works or Doesn't work, the
/// note going back to the agent's pane. `Dev`: its page waits for the user's design decision.
/// Gated at both ways in: the tool is offered only under it (and `AGENT_TOOLS`), the menu row
/// shows only under it. Off, no check is ever added; a file left from a dev run is never read.
pub const SMOKE_CHECKS: FlagState = FlagState::Dev;

/// The MCP library (#629, `manifold_core::mcp_library`): MCP servers installed once in Manifold
/// (Settings, "MCP library"), which every agent started here then has, picked from a catalog that
/// ships with the app and is fetched from the website; with its skills and Claude Code plugins
/// (#637, `manifold_core::library_items`).
///
/// `On` since #630. It runs programs a list names, only after the
/// user's click on a dialog that shows the command with every variable it sets. Gated at every way
/// in: Settings lists the page only under it, the launcher hands a pane no server, skill or plugin
/// without it, the helper has no `--mcp-run` mode, the app answers no helper asking for a server,
/// and no list is ever fetched. Off, a pane's spawn is byte for byte what it was.
pub const MCP_LIBRARY: FlagState = FlagState::On;

/// Terminals that outlive the app (#765, `crates/holder`): each pane's program runs in a
/// `manifold-holder` of its own, and a start attaches to it again (the app's `holders`).
///
/// `On` since #765. It changes WHERE EVERY PANE'S PROGRAM RUNS and
/// can leave processes running after the app ends (the quit asks, `keep_terminals`). Gated at the
/// one way in: the launcher gets holders only under it, for the run that owns the data folder.
/// Off, a pane's spawn is byte for byte what it was, and no holder is started or attached.
pub const KEEP_TERMINALS: FlagState = FlagState::On;

/// The title-bar cat (#748, `manifold_core::cat`): a small white cat in the title bar's free
/// middle, who walks, can be petted and reacts to the agents and the typing; Appearance has her
/// switches.
///
/// `On` since 0.64.0 (#1140). Gated at the one way in: the window makes no cat
/// without it, and Settings shows no row.
pub const TITLE_BAR_CAT: FlagState = FlagState::On;

/// The activity calendar on Home (#677, `manifold_pulse::usage::days`): a year of what Claude
/// Code did, day by day, and a click on a day narrows Home's lists to where it worked.
///
/// `On` since 2026-12-06 (#946). Gated at the one
/// way in: Home reads no transcripts and draws no calendar without it.
pub const ACTIVITY_CALENDAR: FlagState = FlagState::On;

/// Claude Code's memory notes through Settings Sync (#280, `manifold_sync`'s memory round): "Sync
/// Claude memory" in a saved workspace's menu and the memory panel's, and the Sync page's "Claude
/// memory" line with its questions.
///
/// `On` since 0.64.0 (#1140). It writes into Claude Code's memory folders
/// and sends notes to the server. Gated at the one way in: the sync manager gets no memory folders
/// without it, so no round reads, writes or sends a note, and no menu row, Sync page line or
/// question shows.
pub const MEMORY_SYNC: FlagState = FlagState::On;

/// The gallery (#942, `manifold_core::gallery`): themes the user's agents share, offered on the
/// library's page from a signed list, with a picture, Try and Install.
///
/// `Dev` until the gallery's repository and its signed list are there.
/// Gated at the one way in: the library's page shows no Themes part without it, so nothing asks
/// the website for the gallery's list.
pub const GALLERY: FlagState = FlagState::Dev;

/// Mods (#941, #1020, `manifold_mods`): folders of JavaScript in `mods/` that draw a tab in the
/// right panel, with the user's full rights (network, programs, files).
///
/// Out of the release since 2026-12-24 (#1140): mods never shipped and go after
/// 0.64.0. Gated at the one way in: without it the app neither looks at the folder nor starts a mod, so no tab,
/// card or Settings page shows. `Dev` until the code goes, so its tests still run.
pub const MODS: FlagState = FlagState::Dev;

/// Customise (#981, `manifold_core::customise`): Claude Code behind a drawer (#995), told where
/// the guides of themes, layouts and mods are, so the user only describes a look.
///
/// Out of the release since 2026-12-24 (#1140): it never shipped and goes after
/// 0.64.0. Gated at the ways in: Settings' "Customise…" and the Ctrl+K row; without it no drawer
/// ever opens. `Dev` until the code goes, so its tests still run.
pub const CUSTOMISE: FlagState = FlagState::Dev;

/// A saved workspace's About (#1091, `manifold_core::workspace_about`): a short note for its
/// agents, which every agent started there gets and keeps current, whichever Claude account it
/// runs on; it syncs with the workspaces.
///
/// `On` since 0.64.0 (#1140). Gated
/// at the ways in: without it no agent is told an About nor offered `update_workspace_about`, and
/// no workspace menu shows "About…". What a sync brings passes through as any list does.
pub const WORKSPACE_ABOUT: FlagState = FlagState::On;

/// Whether this build is the one that ships: a release build.
pub const PACKAGED: bool = !cfg!(debug_assertions);

/// Every flag, resolved for one build. Resolved once, from constants, so two halves of one
/// feature can never disagree about whether it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub browser_pane: bool,
    pub acp_pane: bool,
    pub port_forwards: bool,
    pub agent_tools: bool,
    pub smoke_checks: bool,
    pub mcp_library: bool,
    pub keep_terminals: bool,
    pub title_bar_cat: bool,
    pub activity_calendar: bool,
    pub memory_sync: bool,
    pub gallery: bool,
    pub mods: bool,
    pub customise: bool,
    pub workspace_about: bool,
}

impl Flags {
    /// The flags of a build that is `packaged` or not.
    pub const fn resolve(packaged: bool) -> Flags {
        Flags {
            // Only where this run can show a page: `this_build` asks [`page_support`] (#487).
            browser_pane: BROWSER_PANE.enabled(packaged),
            acp_pane: ACP_PANE.enabled(packaged),
            port_forwards: PORT_FORWARDS.enabled(packaged),
            agent_tools: AGENT_TOOLS.enabled(packaged),
            smoke_checks: SMOKE_CHECKS.enabled(packaged),
            mcp_library: MCP_LIBRARY.enabled(packaged),
            keep_terminals: KEEP_TERMINALS.enabled(packaged),
            title_bar_cat: TITLE_BAR_CAT.enabled(packaged),
            activity_calendar: ACTIVITY_CALENDAR.enabled(packaged),
            memory_sync: MEMORY_SYNC.enabled(packaged),
            gallery: GALLERY.enabled(packaged),
            mods: MODS.enabled(packaged),
            customise: CUSTOMISE.enabled(packaged),
            workspace_about: WORKSPACE_ABOUT.enabled(packaged),
        }
    }

    /// The flags of this build, in this run: the browser pane only where a page can show
    /// ([`set_page_support`]).
    pub fn this_build() -> Flags {
        let mut flags = Flags::resolve(PACKAGED);
        flags.browser_pane &= page_support();
        flags
    }
}

/// Whether this run can show a browser pane's page: unset, set yes, set no.
static PAGE_SUPPORT: AtomicU8 = AtomicU8::new(0);

/// The app says whether this run can show a browser pane's page (#487): WebView2 on Windows,
/// WKWebView on macOS, WebKitGTK on Linux under X11 in a build with it.
pub fn set_page_support(yes: bool) {
    PAGE_SUPPORT.store(if yes { 1 } else { 2 }, Ordering::Relaxed);
}

/// Whether this run can show a page; before the app says, Windows and macOS can.
pub fn page_support() -> bool {
    match PAGE_SUPPORT.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => cfg!(any(windows, target_os = "macos")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_becomes_a_boolean_by_the_build_alone() {
        for packaged in [false, true] {
            assert!(FlagState::On.enabled(packaged));
            assert!(!FlagState::Off.enabled(packaged));
        }
        assert!(FlagState::Dev.enabled(false));
        assert!(!FlagState::Dev.enabled(true), "an unfinished feature must never ship");
    }

    #[test]
    fn the_dev_features_run_in_a_debug_build_only() {
        let dev = [ACP_PANE, SMOKE_CHECKS, GALLERY, MODS, CUSTOMISE];
        assert_eq!(dev, [FlagState::Dev; 5]);
        let (debug, release) = (Flags::resolve(false), Flags::resolve(true));
        assert!(debug.acp_pane && !release.acp_pane);
        assert!(debug.smoke_checks && !release.smoke_checks);
        // #942: no release asks for the gallery's list before its repository and key exist.
        assert!(debug.gallery && !release.gallery);
        // #1140: both go after 0.64.0, so no release shows them first.
        assert!(debug.mods && !release.mods);
        assert!(debug.customise && !release.customise);
    }

    /// #1140: what 0.64.0 turns on.
    #[test]
    fn the_features_of_0_64_0_ship() {
        let on = [WORKSPACE_ABOUT, TITLE_BAR_CAT, MEMORY_SYNC];
        assert_eq!(on, [FlagState::On; 3]);
        let release = Flags::resolve(true);
        assert!(release.workspace_about && release.title_bar_cat && release.memory_sync);
    }

    #[test]
    fn port_forwards_ship() {
        assert!(Flags::resolve(true).port_forwards);
    }

    /// #765: on since 2026-12-17.
    #[test]
    fn a_release_keeps_terminals_running() {
        assert_eq!(KEEP_TERMINALS, FlagState::On);
        assert!(Flags::resolve(true).keep_terminals);
    }

    /// Pinned, so a merge that brings an old `Dev` back cannot take one out of the release unseen.
    #[test]
    fn the_finished_features_ship() {
        assert_eq!([BROWSER_PANE, AGENT_TOOLS, MCP_LIBRARY, ACTIVITY_CALENDAR], [FlagState::On; 4]);
        let release = Flags::resolve(true);
        assert!(release.agent_tools && release.mcp_library);
        // #946: Home's activity calendar ships.
        assert!(release.activity_calendar);
        // #487: the browser pane ships; a run shows it only where its page exists.
        assert!(release.browser_pane && Flags::resolve(false).browser_pane);
        assert_eq!(page_support(), cfg!(any(windows, target_os = "macos")));
    }
}
