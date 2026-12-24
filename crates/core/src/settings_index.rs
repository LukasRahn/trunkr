//! Settings search (#581): the rows Settings can be searched for, with the words each one shows.
//! The pages draw these rows from this table, so a test in the app proves every one is drawn.

/// A Settings row: its page (as the nav names it), its section, its id (the element the search
/// scrolls to), its label, the line under it and its ⓘ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub page: &'static str,
    pub section: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub desc: Option<&'static str>,
    pub tip: Option<&'static str>,
}

const fn row(
    page: &'static str,
    section: &'static str,
    id: &'static str,
    label: &'static str,
    desc: Option<&'static str>,
    tip: Option<&'static str>,
) -> Row {
    Row { page, section, id, label, desc, tip }
}

/// All tools' ⓘ (#621; Allow all's, #483; what it leaves alone, #641).
pub const ALLOW_ALL_INFO: &str = "Allow: what an agent asks for runs at once, without a card, \
    commands in new panes too. Ask: a card asks you first. Each tool below can differ. Only their \
    own Allow lets through a new workspace (its commands and SSH panes too), closing a tab, port \
    forwards, a workspace's move to another folder, a command in a new SSH pane and a saved \
    workspace with SSH panes (they log in with what Manifold keeps, to a server you allowed on a \
    card while its settings stay the same). Always asking: other commands on your SSH servers, a \
    new SSH profile or port forward, closing a pane the agent did not start, a message to one \
    and switching off a port forward it did not switch on. On this device only.";

/// Screenshot mode's switches' ⓘ (#944).
const SCREENSHOT_INFO: &str = "Screenshot mode hides it in the sidebar, the title bar, the pane \
    headers, Home and the picker; not in what the panes print. Its shortcut is under Keyboard.";

pub const ROWS: &[Row] = &[
    // Terminal
    row(
        "Terminal",
        "Shell & rendering",
        "set-shell",
        "Shell",
        Some("For new terminals."),
        Some("Panes already open keep their current shell."),
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-font-size",
        "Font size",
        Some("Between 6 and 40 pixels."),
        None,
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-zoom",
        "Zoom",
        Some("Ctrl/Cmd + and \u{2212} zoom."),
        Some("Global affects every pane; Per pane only the focused one."),
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-scrollback",
        "Scrollback",
        Some("Lines kept per pane. More uses more memory."),
        None,
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-keep-terminals",
        "Keep terminals running",
        Some("When Manifold quits."),
        Some(
            "Ask asks at each quit. Kept terminals run on until you close their pane, and the next \
             start shows them again. On this device only.",
        ),
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-end-terminals",
        "End all terminals",
        Some("Every kept terminal, the ones no tab shows too."),
        None,
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-wheel",
        "Wheel in full-screen apps",
        Some("For apps that don't take the mouse."),
        Some(
            "E.g. tmux without \"set -g mouse on\". Arrow keys suit vim and less. Page Up/Down \
             lets Claude Code scroll its history inside tmux.",
        ),
    ),
    row(
        "Terminal",
        "Clipboard",
        "set-autocopy",
        "Auto-copy on select & right-click paste",
        None,
        Some(
            "Copies the mouse selection and pastes on right-click. Off lets the app (Claude Code, \
             codex, \u{2026}) copy on its own, and right-click paste stops. Keyboard copy/paste \
             always works.",
        ),
    ),
    row(
        "Terminal",
        "Clipboard",
        "set-warn-multiline",
        "Ask before pasting multiple lines",
        None,
        Some(
            "Each line is sent with Enter: a shell runs them, an agent takes each as a prompt. A \
             single line with a trailing newline is not asked about, unless it holds control \
             keys (Esc, Ctrl+\u{2026}).",
        ),
    ),
    row(
        "Terminal",
        "Startup",
        "set-startcmd",
        "Run on open",
        Some("Typed into every new local terminal, one line each."),
        Some(
            "Ctrl/Cmd+Enter applies, and so does closing Settings. Mode: Claude Code's permission mode.",
        ),
    ),
    // Appearance
    row("Appearance", "Theme", "set-theme", "Theme", None, None),
    row(
        "Appearance",
        "Theme",
        "set-theme-folder",
        "Theme files",
        None,
        Some("Your own themes, one JSON file each. AGENTS.md there says how to write one."),
    ),
    row(
        "Appearance",
        "Theme",
        "set-customise",
        "Customise",
        None,
        Some(
            "Opens Claude Code in a small window. Say how Manifold should look or be arranged, \
            and it makes the theme, layout or mod. Closing the window ends it; what it made stays.",
        ),
    ),
    row(
        "Appearance",
        "Theme",
        "set-framesize",
        "Frame size",
        Some("Title bar height, badge size, and pane padding."),
        None,
    ),
    row("Appearance", "Layout", "set-layout", "Layout", None, None),
    row(
        "Appearance",
        "Layout",
        "set-layout-folder",
        "Layout files",
        None,
        Some("Your own layouts, one JSON file each. AGENTS.md there says how to write one."),
    ),
    row(
        "Appearance",
        "Motion",
        "set-motion",
        "Animations",
        Some("Fades and slides."),
        Some(
            "System follows the OS setting for reduced motion (Windows: Animation effects). Off \
             shows everything at once.",
        ),
    ),
    row("Appearance", "Motion", "set-motion-speed", "Speed", None, None),
    row(
        "Appearance",
        "Title-bar cat",
        "set-cat",
        "Title-bar cat",
        Some("Lives in the title bar."),
        Some(
            "Click to pet her, right-click to mute or hide her. She reacts to your agents and \
             your typing, and never covers a button.",
        ),
    ),
    row(
        "Appearance",
        "Title-bar cat",
        "set-cat-sound",
        "Cat sounds",
        Some("A short meow, rarely."),
        Some("Quiet too while Agent status' sounds are off."),
    ),
    row(
        "Appearance",
        "Screenshot mode hides",
        "set-shot-hosts",
        "Hosts",
        Some("Servers and SSH targets."),
        Some(SCREENSHOT_INFO),
    ),
    row(
        "Appearance",
        "Screenshot mode hides",
        "set-shot-users",
        "User names",
        Some("Yours, SSH logins, accounts."),
        Some(SCREENSHOT_INFO),
    ),
    row(
        "Appearance",
        "Screenshot mode hides",
        "set-shot-folders",
        "Folders",
        Some("Folder names and paths."),
        Some(SCREENSHOT_INFO),
    ),
    // Keyboard
    row(
        "Keyboard",
        "",
        "set-panemod",
        "Pane keys",
        Some("Modifier for pane shortcuts."),
        Some("Sets the default pane keys. Any single shortcut below can still be changed."),
    ),
    row(
        "Keyboard",
        "",
        "set-keys-reset",
        "Reset all",
        None,
        Some(
            "Click a shortcut to change it: press the new keys, Backspace removes it, Escape \
             cancels. Shortcuts the system owns (Alt+F4, Win, Cmd+Tab \u{2026}) cannot be used. \
             Ctrl+letter is a terminal control code and Ctrl+Alt is AltGr; both ask first. Kept \
             per device, not synced.",
        ),
    ),
    row(
        "Keyboard",
        "",
        "set-chord-hints",
        "Shortcut hints while holding a modifier",
        None,
        Some(
            "Hold Alt / Ctrl (Cmd on macOS) and a Manifold chord you type is shown big at the \
             bottom. Keys Manifold does not use go to the pane and show nothing.",
        ),
    ),
    // Claude accounts
    row(
        "Claude accounts",
        "",
        "set-default-account",
        "Default account",
        Some("For new terminals."),
        Some("Unless a workspace sets its own account."),
    ),
    row("Claude accounts", "Accounts", "set-account-add", "+ Add account\u{2026}", None, None),
    // Agent status: Live status first, the others under it.
    row(
        "Agent status",
        "",
        "set-pulse-0",
        "Live status per pane",
        Some("Shows what each pane's Claude agent is doing (adds a hook)."),
        None,
    ),
    row(
        "Agent status",
        "",
        "set-pulse-1",
        "OS notification when unfocused",
        Some("needs input / done"),
        None,
    ),
    row(
        "Agent status",
        "",
        "set-pulse-2",
        "In-app notifications",
        Some("where they show, or Off"),
        Some(
            "A card when another pane needs input or is done, while Manifold is focused. Off shows \
             none; the OS notifications are not affected.",
        ),
    ),
    // Sounds (#758): the switch, then each sound's own file.
    row(
        "Agent status",
        "",
        "set-sounds",
        "Sounds",
        Some("needs you / done"),
        Some(
            "A short sound when an agent needs you, and when one finishes in a pane you are not \
             looking at.",
        ),
    ),
    row(
        "Agent status",
        "",
        "set-sound-needs",
        "Needs you sound",
        None,
        Some("Built-in, or a WAV file of your own (on this device only)."),
    ),
    row(
        "Agent status",
        "",
        "set-sound-done",
        "Done sound",
        None,
        Some("Built-in, or a WAV file of your own (on this device only)."),
    ),
    row(
        "Agent status",
        "",
        "set-pulse-3",
        "Show mode \u{b7} subagents \u{b7} duration in the header",
        None,
        None,
    ),
    row(
        "Agent status",
        "",
        "set-pulse-4",
        "Show account usage in the header",
        Some("this account's plan limits (Week \u{b7} 5h %)"),
        None,
    ),
    row(
        "Agent status",
        "",
        "set-resume-sessions",
        "Resume agent sessions",
        None,
        Some(
            "At start, each restored pane continues the Claude Code session it was running, \
             instead of starting fresh. Needs Live status per pane. Local panes only.",
        ),
    ),
    // Agent tools
    row(
        "Agent tools",
        "",
        "set-agent-tools",
        "Agent tools",
        Some("Agents can ask Manifold for things"),
        Some(
            "Agents in Manifold's panes can ask Manifold for things through an MCP server. \
             Whatever changes something asks you on a card first. Off: new panes get no tools, \
             and calls from the open ones are refused. Programs running in a pane can read the \
             passwords and keys Manifold stores: Ask and Allow guard only what agents ask \
             Manifold for.",
        ),
    ),
    row(
        "Agent tools",
        "",
        "set-agent-tools-all",
        "All tools",
        Some("Ask first, or allow without asking"),
        Some(ALLOW_ALL_INFO),
    ),
    row("Agent tools", "Agents", "set-tools-claude", "Claude Code", None, None),
    row("Agent tools", "Agents", "set-tools-opencode", "OpenCode", None, None),
    row("Agent tools", "Agents", "set-tools-acp", "Agent pane", None, None),
    row(
        "Agent tools",
        "Agents",
        "set-codex",
        "Codex",
        Some("Once, in its config"),
        Some(
            "Codex finds tools only in its own config: this adds one entry to its config.toml. \
             In a Manifold pane Codex can then ask Manifold for things; elsewhere the entry offers \
             nothing.",
        ),
    ),
    // MCP library
    row(
        "MCP library",
        "Library",
        "set-mcp-part",
        "Library",
        // None: the part switch beside it names them, and a line would run under it.
        None,
        Some(
            "Skills and plugins are for Claude Code: every Claude Code started in Manifold from \
             now on has the ones installed here. Their files come from their publishers' \
             repositories on GitHub, at the commit the list names, and each is checked before \
             it is put in place. A plugin can run code on this computer. On this device only, \
             never synced.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-manifold",
        "Manifold",
        Some("Agents ask Manifold for things."),
        Some(
            "Manifold's own tools: open folders, files and pages, run commands in new panes, \
             use your SSH profiles. What they may do without asking is set under Agent tools.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-agents",
        "Agents",
        Some("Claude Code, OpenCode and agent panes."),
        Some(
            "Every agent started in Manifold from now on has the servers that are switched on; \
             one already running keeps what it started with. Nothing is written into an \
             agent's own settings. A saved workspace can choose its servers in its menu, MCP \
             servers. A server at an address is not offered to agent panes yet.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-codex",
        "Codex",
        Some("On a click, in its config."),
        Some(
            "Codex reads servers only from its own config.toml. Update writes an entry for \
             every program that is switched on and removes the ones that left; only entries \
             that are Manifold's are touched. A server at an address is not written there, \
             and a workspace's choice does not reach Codex.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-custom",
        "Custom server",
        Some("A command or an address of your own."),
        Some(
            "A program that speaks MCP on its standard input and output (npx, uvx, docker, \
             your own), or an https address. Its variables are stored encrypted.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-import",
        "Import",
        Some("From Claude Code, Claude Desktop, Cursor or Codex."),
        Some(
            "Lists the servers those apps have on this computer with what each runs, and \
             installs the ones you tick, their variables stored encrypted. Their files are \
             only read. An address that needs a header or a token there cannot be taken over.",
        ),
    ),
    row(
        "MCP library",
        "Add",
        "set-mcp-list",
        "Server list",
        Some("Ships with Manifold."),
        Some(
            "The list ships with Manifold, each package at one version. An install \
             shows what it runs and copies it: a later change of the list changes nothing you \
             installed. A search also asks the MCP Registry with what you type. On this device \
             only, never synced.",
        ),
    ),
    // Mods
    row(
        "Mods",
        "",
        "set-mods-folder",
        "Folder",
        Some("In Manifold's data folder."),
        Some(
            "Each mod is a folder there: a mod.json and JavaScript. AGENTS.md tells an agent how \
             to write one, PROBLEMS.txt what went wrong.",
        ),
    ),
    // SSH
    row(
        "SSH",
        "Profiles",
        "set-ssh-add",
        "Add profile",
        Some("Hosts from ~/.ssh/config are offered automatically."),
        Some("A stored password is encrypted with the OS keychain."),
    ),
    row(
        "SSH",
        "Groups",
        "set-sshgrp-add",
        "Add group",
        Some("Several profiles at once."),
        Some("Pick a group in the new-workspace wizard and it opens one pane per profile."),
    ),
    // Port forwards
    row(
        "Port forwards",
        "",
        "set-pf-restore",
        "Restore port forwards at start",
        None,
        Some(
            "Forwards that were on when Manifold closed come back on. One that changed on another \
             device stays off.",
        ),
    ),
    // Manifold account: signed out, then signed in.
    row("Manifold account", "", "set-account-signedout", "Not signed in", None, None),
    row(
        "Manifold account",
        "",
        "set-account-confirm",
        "Confirm your address",
        Some("Click the link in the mail we sent you."),
        Some("Settings Sync needs a confirmed address."),
    ),
    row("Manifold account", "", "set-account-username-change", "Change name\u{2026}", None, None),
    row(
        "Manifold account",
        "",
        "set-account-leaderboard",
        "Show me on the public leaderboard",
        Some("Username and active time, on the website."),
        None,
    ),
    row(
        "Manifold account",
        "",
        "set-account-premium",
        "Premium",
        Some("Settings Sync, for now."),
        Some("Every account has it during the alpha. After it, a code gives it."),
    ),
    row(
        "Manifold account",
        "",
        "set-totp",
        "Two-factor authentication",
        Some("A code from an authenticator app at sign-in."),
        Some("A stolen password is then not enough on its own. Backup codes cover a lost phone."),
    ),
    row(
        "Manifold account",
        "",
        "set-account-methods",
        "Sign-in methods",
        Some("Password, Google and others."),
        Some("Add or remove a way to sign in, set or change the password."),
    ),
    row(
        "Manifold account",
        "",
        "set-account-devices",
        "Devices",
        Some("Where this account is signed in."),
        Some("Sign out a device you no longer use."),
    ),
    row(
        "Manifold account",
        "",
        "set-account-logout",
        "Log out",
        Some("Signs this device out. Sync pauses."),
        None,
    ),
    row(
        "Manifold account",
        "",
        "set-account-delete",
        "Delete account",
        Some("Deletes the account and everything stored with it."),
        Some(
            "Synced settings, two-factor, linked sign-ins and the leaderboard entry go with it. \
             The settings on your devices stay.",
        ),
    ),
    // Sync: which rows show goes by the sync's state.
    row(
        "Sync",
        "",
        "set-sync-trust",
        "Trust this device",
        Some("Unlock sync automatically on next launch."),
        None,
    ),
    row(
        "Sync",
        "",
        "set-sync-areas",
        "Sync on this device",
        None,
        Some("Off: this device neither sends nor takes it. Other devices keep syncing it."),
    ),
    // Its area rows (#395), labelled as `manifold_sync::report::Area::label` names them.
    row("Sync", "", "set-sync-area-settings", "Settings", None, None),
    row("Sync", "", "set-sync-area-workspaces", "Workspaces", None, None),
    row("Sync", "", "set-sync-area-claude-accounts", "Claude accounts", None, None),
    row("Sync", "", "set-sync-area-claude-logins", "Claude logins", None, None),
    row("Sync", "", "set-sync-area-ssh-profiles", "SSH profiles", None, None),
    row("Sync", "", "set-sync-area-ssh-groups", "SSH groups", None, None),
    row("Sync", "", "set-sync-area-favorites", "Favorites", None, None),
    row(
        "Sync",
        "",
        "set-sync-area-theme-files",
        "Theme files",
        None,
        Some("Off until you switch it on on this device. A file over 64 KB stays on its device."),
    ),
    // Discord
    row(
        "Discord",
        "Rich Presence",
        "set-discord-presence",
        "Show Manifold in my Discord status",
        None,
        Some(
            "Shows the number of tabs, panes and working agents, and how long Manifold has been \
             open. Needs the Discord app running on this computer.",
        ),
    ),
    row(
        "Discord",
        "Rich Presence",
        "set-discord-workspace",
        "Show workspace name",
        None,
        Some(
            "Adds the name of the workspace you are in. Everyone who can see your Discord profile \
             sees it.",
        ),
    ),
    row(
        "Discord",
        "Rich Presence",
        "set-discord-tokens",
        "Show tokens",
        None,
        Some(
            "Adds the tokens you used with Claude Code in the last 30 days. Everyone who can see \
             your Discord profile sees it.",
        ),
    ),
    row("Discord", "Rich Presence", "set-discord-status", "Discord status", None, None),
    // Updates & help
    row("Updates & help", "Updates", "set-version", "Version", None, None),
    row("Updates & help", "Updates", "set-update", "Update", None, None),
    row("Updates & help", "Help", "set-whats-new", "What's new", Some("Release notes."), None),
    row(
        "Updates & help",
        "Help",
        "set-tour-replay",
        "Welcome tour",
        Some("Replay the walkthrough."),
        None,
    ),
    row(
        "Updates & help",
        "Help",
        "set-bug-report",
        "Report a bug",
        Some("In the Manifold community on Discord."),
        None,
    ),
    row(
        "Updates & help",
        "Help",
        "set-notices",
        "Third-party notices",
        Some("Open-source licenses."),
        None,
    ),
];

/// Row `id` of the table; a page asking for one it lacks is a bug.
pub fn row_of(id: &str) -> &'static Row {
    ROWS.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no Settings row {id}"))
}

/// Whether `query` is in any of `texts`, ignoring case; never for a blank query.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    !query.is_empty() && texts.iter().any(|t| t.to_lowercase().contains(&query))
}

/// The rows whose label, line under it or ⓘ holds `query`, in the table's order.
pub fn search(query: &str) -> Vec<&'static Row> {
    let words = |r: &Row| [r.label, r.desc.unwrap_or_default(), r.tip.unwrap_or_default()];
    ROWS.iter().filter(|r| matches(query, &words(r))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_found() {
        for (i, r) in ROWS.iter().enumerate() {
            assert!(ROWS[..i].iter().all(|o| o.id != r.id), "{} twice", r.id);
            assert_eq!(row_of(r.id), r);
        }
    }

    /// #864: Agent tools' ⓘ says what Ask and Allow do not guard, as the Allow's confirm does.
    #[test]
    fn agent_tools_tip_says_what_ask_and_allow_do_not_guard() {
        let tip = row_of("set-agent-tools").tip.expect("a tip");
        assert!(tip.ends_with(crate::agent_tools::STORED_NOTE), "{tip}");
    }

    #[test]
    fn search_reads_labels_lines_and_tips_without_case() {
        let ids = |q: &str| search(q).iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids("scrollback"), ["set-scrollback"], "a label");
        assert_eq!(ids("PIXELS"), ["set-font-size"], "a line under it, any case");
        assert!(ids("tmux").contains(&"set-wheel"), "an \u{24d8}");
        assert!(ids("  ").is_empty() && ids("").is_empty(), "a blank query finds nothing");
        assert!(ids("no such words anywhere").is_empty());
    }
}
