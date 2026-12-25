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
    own Allow lets through a new project or saved tab (its commands and SSH panes too), closing a \
    tab, port forwards, a project's move to another folder, a command in a new SSH pane and a \
    saved tab with SSH panes (they log in with what Trunkr keeps, to a server you allowed on a \
    card while its settings stay the same). Always asking: other commands on your SSH servers, a \
    new SSH profile or port forward, closing a pane the agent did not start, a message to one \
    and switching off a port forward it did not switch on. On this device only.";

/// Settings › Agents: what tells the user of an agent that waits.
pub const NEEDS_YOU: &str = "When an agent needs you";
const PERMISSIONS: Option<&str> =
    Some("How much it does without asking, in panes that start from now on.");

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
        Some("When Trunkr quits."),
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
        "set-framesize",
        "Frame size",
        Some("Pane header height, text size, and pane padding."),
        None,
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
        Some("Quiet too while the agents' sounds are off."),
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
            "Hold Alt / Ctrl (Cmd on macOS) and a Trunkr chord you type is shown big at the \
             bottom. Keys Trunkr does not use go to the pane and show nothing.",
        ),
    ),
    // Agents: the default and the limit, each agent's own part, the others.
    row(
        "Agents",
        "",
        "set-default-agent",
        "Default agent",
        None,
        Some("What a new agent pane runs, unless you pick another."),
    ),
    row(
        "Agents",
        "",
        "set-failover",
        "Switch at a limit",
        None,
        Some(
            "When an account is full, the pane goes on with the same conversation on your next \
             account.",
        ),
    ),
    row("Agents", "Claude Code", "set-permissions-claude", "Permissions", None, PERMISSIONS),
    row(
        "Agents",
        "Claude Code",
        "set-new-panes-claude",
        "New panes use",
        None,
        Some("One of your Claude accounts. A saved workspace can set its own."),
    ),
    row("Agents", "Claude Code", "set-account-add-claude", "Add account", None, None),
    row("Agents", "Codex", "set-permissions-codex", "Permissions", None, PERMISSIONS),
    row(
        "Agents",
        "Codex",
        "set-new-panes-codex",
        "New panes use",
        None,
        Some("One of your Codex accounts. They stay on this device."),
    ),
    row("Agents", "Codex", "set-account-add-codex", "Add account", None, None),
    row("Agents", "OpenCode", "set-permissions-opencode", "Permissions", None, PERMISSIONS),
    row(
        "Agents",
        "OpenCode",
        "set-new-panes-opencode",
        "New panes use",
        None,
        Some("One of your OpenCode accounts. They stay on this device."),
    ),
    row("Agents", "OpenCode", "set-account-add-opencode", "Add account", None, None),
    row("Agents", "Other agents", "set-agents-look", "Check again", None, None),
    // Agent status first, the others under it.
    row(
        "Agents",
        NEEDS_YOU,
        "set-pulse-0",
        "Agent status",
        Some("Shows what each pane's agent is doing."),
        Some("Adds a hook to Claude Code's settings. Off takes it out again."),
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-pulse-1",
        "System notifications",
        Some("While Trunkr is not in front."),
        None,
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-pulse-2",
        "Messages for agents",
        Some("When one needs you or is done."),
        Some(
            "At the top right when an agent in another pane needs you or is done. Off: only the \
             bell shows it.",
        ),
    ),
    // Sounds (#758): the switch, then each sound's own file.
    row(
        "Agents",
        NEEDS_YOU,
        "set-sounds",
        "Sounds",
        Some("When one needs you or is done."),
        Some(
            "A short sound when an agent needs you, and when one finishes in a pane you are not \
             looking at.",
        ),
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-sound-needs",
        "Needs you sound",
        None,
        Some("Built-in, or a WAV file of your own (on this device only)."),
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-sound-done",
        "Done sound",
        None,
        Some("Built-in, or a WAV file of your own (on this device only)."),
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-resume-sessions",
        "Resume agent sessions",
        None,
        Some(
            "At start, each restored pane goes on with the conversation its Claude Code, Codex or \
             OpenCode was in, instead of starting fresh. Needs agent status. Local panes only.",
        ),
    ),
    // Agent tools
    row(
        "Agent tools",
        "",
        "set-agent-tools",
        "Agent tools",
        Some("Agents can ask Trunkr for things"),
        Some(
            "Agents in Trunkr's panes can ask Trunkr for things through an MCP server. \
             Whatever changes something asks you on a card first. Off: new panes get no tools, \
             and calls from the open ones are refused. Programs running in a pane can read the \
             passwords and keys Trunkr stores: Ask and Allow guard only what agents ask \
             Trunkr for.",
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
    row(
        "Agent tools",
        "Agents",
        "set-codex",
        "Codex",
        Some("Once, in its config"),
        Some(
            "Codex finds tools only in its own config: this adds one entry to its config.toml. \
             In a Trunkr pane Codex can then ask Trunkr for things; elsewhere the entry offers \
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
            "Skills and plugins are for Claude Code: every Claude Code started in Trunkr from \
             now on has the ones installed here. Their files come from their publishers' \
             repositories on GitHub, at the commit the list names, and each is checked before \
             it is put in place. A plugin can run code on this computer. On this device only, \
             never synced.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-tools",
        "Trunkr",
        Some("Agents ask Trunkr for things."),
        Some(
            "Trunkr's own tools: open folders, files and pages, run commands in new panes, \
             use your SSH profiles. What they may do without asking is set under Agent tools.",
        ),
    ),
    row(
        "MCP library",
        "Active",
        "set-mcp-agents",
        "Agents",
        Some("Claude Code and OpenCode."),
        Some(
            "Every agent started in Trunkr from now on has the servers that are switched on; \
             one already running keeps what it started with. Nothing is written into an \
             agent's own settings. A saved workspace can choose its servers in its menu, MCP \
             servers.",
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
             that are Trunkr's are touched. A server at an address is not written there, \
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
        Some("Ships with Trunkr."),
        Some(
            "The list ships with Trunkr, each package at one version. An install \
             shows what it runs and copies it: a later change of the list changes nothing you \
             installed. A search also asks the MCP Registry with what you type. On this device \
             only, never synced.",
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
            "Forwards that were on when Trunkr closed come back on. One that changed on another \
             device stays off.",
        ),
    ),
    // Trunkr account: signed out, then signed in.
    row("Trunkr account", "", "set-account-signedout", "Not signed in", None, None),
    row(
        "Trunkr account",
        "",
        "set-account-confirm",
        "Confirm your address",
        Some("Click the link in the mail we sent you."),
        Some("Settings Sync needs a confirmed address."),
    ),
    row("Trunkr account", "", "set-account-username-change", "Change name\u{2026}", None, None),
    row(
        "Trunkr account",
        "",
        "set-account-leaderboard",
        "Show me on the public leaderboard",
        Some("Username and active time, on the website."),
        None,
    ),
    row(
        "Trunkr account",
        "",
        "set-account-premium",
        "Premium",
        Some("Settings Sync, for now."),
        Some("Every account has it during the alpha. After it, a code gives it."),
    ),
    row(
        "Trunkr account",
        "",
        "set-totp",
        "Two-factor authentication",
        Some("A code from an authenticator app at sign-in."),
        Some("A stolen password is then not enough on its own. Backup codes cover a lost phone."),
    ),
    row(
        "Trunkr account",
        "",
        "set-account-methods",
        "Sign-in methods",
        Some("Password, Google and others."),
        Some("Add or remove a way to sign in, set or change the password."),
    ),
    row(
        "Trunkr account",
        "",
        "set-account-devices",
        "Devices",
        Some("Where this account is signed in."),
        Some("Sign out a device you no longer use."),
    ),
    row(
        "Trunkr account",
        "",
        "set-account-logout",
        "Log out",
        Some("Signs this device out. Sync pauses."),
        None,
    ),
    row(
        "Trunkr account",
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
    // Its area rows (#395), labelled as `trunkr_sync::report::Area::label` names them.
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
        "Show Trunkr in my Discord status",
        None,
        Some(
            "Shows the number of tabs, panes and working agents, and how long Trunkr has been \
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
        Some("In the Trunkr community on Discord."),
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

/// The rows whose label, line under it or ⓘ holds `query`, in the table's order; then the ones that
/// hold each of its words, there or in their section's title ("codex account").
pub fn search(query: &str) -> Vec<&'static Row> {
    let texts = |r: &Row| [r.label, r.desc.unwrap_or_default(), r.tip.unwrap_or_default()];
    let whole = |r: &&Row| matches(query, &texts(r));
    let by_word = |r: &&Row| {
        let [label, desc, tip] = texts(r);
        let mut words = query.split_whitespace().peekable();
        words.peek().is_some() && words.all(|word| matches(word, &[r.section, label, desc, tip]))
    };
    let rest = ROWS.iter().filter(|r| !whole(r) && by_word(r));
    ROWS.iter().filter(whole).chain(rest).collect()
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
        assert_eq!(ids("codex add")[0], "set-account-add-codex", "a section and a label");
        assert_eq!(ids("claude accounts")[0], "set-new-panes-claude", "a phrase first");
    }
}
