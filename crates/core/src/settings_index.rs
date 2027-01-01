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

/// Most tools' ⓘ (#621; Allow all's, #483; what it leaves alone, #641).
pub const ALLOW_MOST_INFO: &str = if crate::agent_tools::DRAWS_WINDOW {
    "Allow: what an agent asks for runs at once, commands in new panes too. A tool this leaves \
     out, like a picture of this window, has its own choice below, or always asks."
} else {
    "Allow: what an agent asks for runs at once, commands in new panes too. A tool this leaves \
     out has its own choice below, or always asks."
};

/// The key this system's shortcuts are with, as the user reads it.
macro_rules! ctrl {
    ($before:literal, $after:literal) => {
        if cfg!(target_os = "macos") {
            concat!($before, "Cmd", $after)
        } else {
            concat!($before, "Ctrl", $after)
        }
    };
}

/// Settings › Agents: what tells the user of an agent that waits.
pub const NEEDS_YOU: &str = "When an agent needs you";
const PERMISSIONS: Option<&str> =
    Some("How much it does without asking, in panes that start from now on.");
const VERSION: Option<&str> = Some(
    "Updated by its own command, in a tab where you see it. The newest one is looked up while this \
     page is open.",
);

/// Settings › Account's row that unfolds what this device syncs, and the section of the rows in it.
pub const SYNC_AREAS: &str = "set-sync-areas";
pub const SYNC_AREAS_IN: &str = "Sync \u{b7} What this device syncs";

/// Settings › Servers' part with the port forwards, and its rows' section.
pub const FORWARDS: &str = "Port forwards";

/// The page a row names that is no page of Settings: the window's Library.
pub const LIBRARY: &str = "Library";

/// What copies a terminal's text besides.
const COPIES: &str = if cfg!(target_os = "macos") {
    "Text you mark is on the clipboard at once. Cmd+C copies it either way."
} else {
    "Text you mark is on the clipboard at once. Ctrl+C copies it either way, and without marked \
     text it stops the program as always."
};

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
        "set-scrollback",
        "Scrollback",
        Some("Lines kept per pane. More uses more memory."),
        None,
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-keep-terminals",
        "Keep agents and terminals running",
        Some("When Trunkr quits."),
        Some("Terminals and agents at work run on, and the next start shows them again."),
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-end-terminals",
        "End all running agents and terminals",
        Some("The ones no tab shows too."),
        None,
    ),
    row(
        "Terminal",
        "Shell & rendering",
        "set-wheel",
        "Mouse wheel in full-screen programs",
        Some("In vim, less and the like."),
        Some(
            "Line by line suits vim and less. Page by page lets Claude Code scroll its history \
             inside tmux.",
        ),
    ),
    row(
        "Terminal",
        "Text & cursor",
        "set-term-font",
        "Font",
        None,
        Some("The monospace fonts of this computer. Other devices keep theirs."),
    ),
    row(
        "Terminal",
        "Text & cursor",
        "set-font-size",
        "Font size",
        Some("Between 6 and 40 pixels."),
        None,
    ),
    row(
        "Terminal",
        "Text & cursor",
        "set-zoom",
        "Zoom",
        Some(ctrl!("What ", " + and \u{2212} change.")),
        Some("Global changes every pane, Per pane only the focused one."),
    ),
    row(
        "Terminal",
        "Text & cursor",
        "set-cursor",
        "Cursor",
        None,
        Some("A program that asks for another, as many editors do, gets it."),
    ),
    row("Terminal", "Text & cursor", "set-cursor-blink", "Blinking cursor", None, None),
    row(
        "Terminal",
        "Mouse & clipboard",
        "set-links",
        "Links open in",
        Some("In terminals and chats."),
        Some(ctrl!(
            "Hold ",
            " for the other way. An address of this computer opens beside its terminal."
        )),
    ),
    row(
        "Terminal",
        "Mouse & clipboard",
        "set-right-click",
        "Right-click pastes",
        None,
        Some("Off, a right-click opens a menu. With this on, Shift and right-click does."),
    ),
    row("Terminal", "Mouse & clipboard", "set-autocopy", "Copy on select", None, Some(COPIES)),
    row(
        "Terminal",
        "Mouse & clipboard",
        "set-warn-multiline",
        "Ask before pasting multiple lines",
        None,
        Some("Each line is sent with Enter: a shell runs them, an agent takes each as a prompt."),
    ),
    row(
        "Terminal",
        "Startup",
        "set-startcmd",
        "Run on open",
        Some("Typed into every new local terminal, one line each."),
        Some(ctrl!("", "+Enter applies it, and so does closing Settings.")),
    ),
    // Appearance
    row("Appearance", "Theme", "set-theme", "Theme", None, None),
    row(
        "Appearance",
        "Theme",
        "set-theme-system",
        "Follow the system",
        Some("Day and night change with your computer."),
        Some(
            "The theme you pick shows at once, and is the day's or the night's from then on. A sun \
             or a moon marks the one that comes next.",
        ),
    ),
    row(
        "Appearance",
        "Theme",
        "set-theme-folder",
        "Theme files",
        Some("Your own themes, one file each."),
        Some("AGENTS.md in the folder says how to write one."),
    ),
    row(
        "Appearance",
        "Panes and title bar",
        "set-framesize",
        "Pane headers",
        Some("Compact, normal or large."),
        None,
    ),
    row(
        "Appearance",
        "Panes and title bar",
        "set-cat",
        "Title-bar cat",
        Some("She walks along the title bar and reacts to your agents."),
        Some("Click to pet her. Her sounds are in this row's menu, or right-click her."),
    ),
    row(
        "Appearance",
        "Motion",
        "set-motion",
        "Animations",
        Some("Fades and slides."),
        Some("System follows the reduced motion setting of your computer."),
    ),
    row("Appearance", "Motion", "set-motion-speed", "Speed", None, None),
    // Keyboard
    row(
        "Keyboard",
        "",
        "set-panemod",
        "Pane keys",
        Some("The modifier of the pane shortcuts."),
        Some("Any single shortcut below can still be changed."),
    ),
    row(
        "Keyboard",
        "",
        "set-chord-hints",
        "Shortcut hints",
        Some("While you hold a modifier key."),
        Some(ctrl!("Hold Alt or ", ", and the shortcut you type shows big at the bottom.")),
    ),
    row(
        "Keyboard",
        "",
        "set-keys-reset",
        "Reset all",
        None,
        Some(
            "Click a shortcut to change it: press the new keys, Backspace removes it, Esc \
             cancels. Shortcuts stay on this device.",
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
        "set-agent-chat",
        "Open agents as a chat",
        None,
        Some(
            "New agent panes show the conversation instead of the terminal. A pane's menu switches \
             between both.",
        ),
    ),
    row(
        "Agents",
        "",
        "set-chat-links",
        "Ask where files open",
        None,
        Some("A click on a file in a chat asks where it goes. Off, it opens in Trunkr."),
    ),
    row(
        "Agents",
        "",
        "set-chat-pages",
        "Pages in answers",
        Some("Agents draw charts, tables and mockups"),
        Some(
            "Off, a page in an answer shows as its code, and an agent that starts hears nothing of \
             pages. Those there are stay in the list of pages.",
        ),
    ),
    row(
        "Agents",
        "",
        "set-failover",
        "Switch at a limit",
        None,
        Some(
            "When an account is full, the pane goes on with the same conversation on the account \
             with the most room.",
        ),
    ),
    row(
        "Agents",
        "",
        "set-continue",
        "Continue after a limit",
        None,
        Some(
            "An agent that stopped at a limit goes on by itself once that is over. Off, the line \
             under it has a button for that.",
        ),
    ),
    row(
        "Agents",
        "",
        "set-awake",
        "Keep the computer awake",
        Some("While agents work, not on battery"),
        Some(
            "While Trunkr is open. The screen still turns off, and the lid and its own menu still \
             send it to sleep.",
        ),
    ),
    row("Agents", "Claude Code", "set-version-claude", "Version", None, VERSION),
    row("Agents", "Claude Code", "set-permissions-claude", "Permissions", None, PERMISSIONS),
    row(
        "Agents",
        "Claude Code",
        "set-new-panes-claude",
        "New panes use",
        None,
        Some(
            "One of your Claude accounts, or Automatic: the one with the most room. A saved tab can \
             have its own.",
        ),
    ),
    row("Agents", "Claude Code", "set-account-add-claude", "Add account", None, None),
    row("Agents", "Codex", "set-version-codex", "Version", None, VERSION),
    row("Agents", "Codex", "set-permissions-codex", "Permissions", None, PERMISSIONS),
    row(
        "Agents",
        "Codex",
        "set-new-panes-codex",
        "New panes use",
        None,
        Some(
            "One of your Codex accounts, which stay on this device. Automatic takes the one with \
             the most room.",
        ),
    ),
    row("Agents", "Codex", "set-account-add-codex", "Add account", None, None),
    row("Agents", "OpenCode", "set-version-opencode", "Version", None, VERSION),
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
        Some("At the top right, when one needs you or is done."),
        Some(
            "Off: only the bell shows it. The same for a command that ran for more than 30 seconds and \
             ends where you are not looking.",
        ),
    ),
    // Sounds (#758): the switch, then each sound's own file.
    row(
        "Agents",
        NEEDS_YOU,
        "set-sounds",
        "Sounds",
        Some("When one needs you, or is done where you are not looking."),
        None,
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
        "Resume conversations",
        Some("At start, each pane goes on where its agent was."),
        Some("Claude Code, Codex and OpenCode, in local panes. Needs agent status."),
    ),
    row(
        "Agents",
        NEEDS_YOU,
        "set-go-on",
        "Go on after a restart",
        Some("Agents at work that stopped with Trunkr or the computer."),
        Some(
            "Each hears what happened, and looks at what is done first. When Trunkr stops hard \
              twice within half an hour, they wait for your go.",
        ),
    ),
    // Agent tools
    row(
        "Agent tools",
        "",
        "set-agent-tools",
        "Agent tools",
        Some("Agents can ask Trunkr for things."),
        Some(
            "Off: new panes get no tools, and calls from the open ones are refused. Programs \
             running in a pane can read the passwords and keys Trunkr stores: Ask and Allow guard \
             only what agents ask Trunkr for.",
        ),
    ),
    row(
        "Agent tools",
        "",
        "set-agent-tools-all",
        "Most tools",
        Some("Servers, websites, new projects and worktrees still ask."),
        Some(ALLOW_MOST_INFO),
    ),
    row("Agent tools", "Agents", "set-tools-claude", "Claude Code", None, None),
    row("Agent tools", "Agents", "set-tools-opencode", "OpenCode", None, None),
    row(
        "Agent tools",
        "Agents",
        "set-codex",
        "Codex",
        Some("Adds an entry to its config.toml"),
        Some(
            "This adds one entry to Codex's config.toml, with which Codex can ask Trunkr for \
             things. Outside Trunkr's panes the entry offers nothing.",
        ),
    ),
    // The Library: a page of the window, which a search only leads to.
    row(
        LIBRARY,
        "",
        "set-library",
        "Library",
        Some("MCP servers, skills and plugins for your agents."),
        None,
    ),
    // Servers
    row(
        "Servers",
        "Your servers",
        "set-ssh-add",
        "Add server",
        Some(ctrl!("Hosts in your SSH config need no entry: find them with ", "+K.")),
        Some("A stored password is encrypted with the keychain of your computer."),
    ),
    row(
        "Servers",
        "Groups",
        "set-sshgrp-add",
        "Add group",
        Some("Several servers at once."),
        Some("Pick a group for a new tab, and it opens one pane per server."),
    ),
    row(
        "Servers",
        FORWARDS,
        "set-pf-restore",
        "Restore port forwards at start",
        None,
        Some(
            "Forwards that were on when Trunkr closed come back on. One that changed on another \
             device stays off.",
        ),
    ),
    // Account: the Trunkr account, signed out, then signed in.
    row(
        "Account",
        "Trunkr account",
        "set-account-signedout",
        "Not signed in",
        Some("With an account your settings sync between your devices."),
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-confirm",
        "Confirm your address",
        Some("Click the link in the mail we sent you."),
        Some("Sync needs a confirmed address."),
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-username-change",
        "Change name\u{2026}",
        None,
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-premium",
        "Premium",
        Some("Sync, for now."),
        Some("Every account has it during the alpha. After it, a code gives it."),
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-leaderboard",
        "Show me on the public leaderboard",
        Some("Username and active time: public, but on no page yet."),
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-totp",
        "Two-factor authentication",
        Some("A code from an authenticator app at sign-in."),
        Some("A stolen password is then not enough on its own. Backup codes cover a lost phone."),
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-methods",
        "Sign-in methods",
        Some("Password, Google and others."),
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-devices",
        "Devices",
        Some("Where this account is signed in."),
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-logout",
        "Sign out",
        Some("Signs this device out. Sync pauses."),
        None,
    ),
    row(
        "Account",
        "Trunkr account",
        "set-account-delete",
        "Delete account",
        Some("Deletes the account and everything stored with it."),
        Some("The settings on your devices stay."),
    ),
    // Sync: which rows show goes by the sync's state.
    row(
        "Account",
        "Sync",
        "set-sync-trust",
        "Trust this device",
        Some("Sync unlocks by itself at the next start."),
        None,
    ),
    row(
        "Account",
        "Sync",
        "set-sync-disable",
        "Disable sync",
        Some("On this device. The others go on."),
        None,
    ),
    row(
        "Account",
        "Sync",
        SYNC_AREAS,
        "What this device syncs",
        None,
        Some("Off: this device neither sends nor takes it. Other devices keep syncing it."),
    ),
    // Its area rows (#395), labelled as `trunkr_sync::report::Area::label` names them.
    row("Account", SYNC_AREAS_IN, "set-sync-area-settings", "Settings", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-workspaces", "Projects", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-claude-accounts", "Claude accounts", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-claude-logins", "Claude logins", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-ssh-profiles", "Servers", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-ssh-groups", "Server groups", None, None),
    row("Account", SYNC_AREAS_IN, "set-sync-area-favorites", "Favorites", None, None),
    row(
        "Account",
        SYNC_AREAS_IN,
        "set-sync-area-theme-files",
        "Theme files",
        None,
        Some("Off until you switch it on on this device. A file over 64 KB stays on its device."),
    ),
    // Discord
    row(
        "Account",
        "Discord",
        "set-discord-presence",
        "Show Trunkr in my Discord status",
        Some("How many tabs, panes and agents, and since when."),
        Some(
            "Everyone who sees your profile sees it. Nothing there? In Discord, turn on sharing \
             under Settings \u{2192} Activity Privacy.",
        ),
    ),
    row(
        "Account",
        "Discord",
        "set-discord-workspace",
        "Show the project's name",
        None,
        Some("Everyone who sees your Discord profile sees the project you are in."),
    ),
    row(
        "Account",
        "Discord",
        "set-discord-tokens",
        "Show tokens",
        None,
        Some(
            "The tokens you used with Claude Code in the last 30 days, for everyone who sees your \
              Discord profile.",
        ),
    ),
    // Updates & help
    row("Updates & help", "Updates", "set-version", "Version", None, None),
    row("Updates & help", "Updates", "set-update", "Update", None, None),
    row("Updates & help", "Help", "set-whats-new", "What's new", Some("Release notes."), None),
    row(
        "Updates & help",
        "Help",
        "set-first-steps",
        "First steps",
        Some("The introduction, and a tour of the window."),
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

/// Plain words a row is looked for by and does not say itself. The Theme row is found by every
/// built-in theme's name too.
const WORDS: &[(&str, &str)] = &[
    ("set-theme", "dark mode light mode colour colours color colors look skin"),
    ("set-theme-system", "auto automatic automatically dark light switch sunset schedule os"),
    ("set-theme-folder", "colour colours color colors own custom"),
    ("set-term-font", "typeface family monospace"),
    ("set-font-size", "text letters bigger smaller"),
    ("set-cursor", "caret block bar underline"),
    ("set-cursor-blink", "caret flash"),
    ("set-links", "browser url web page address"),
    ("set-right-click", "mouse menu paste context"),
    ("set-zoom", "text size bigger smaller"),
    ("set-framesize", "size bigger smaller"),
    ("set-scrollback", "history buffer"),
    ("set-keep-terminals", "quit exit close background chat"),
    ("set-autocopy", "mouse clipboard"),
    ("set-cat", "pet animal"),
    ("set-panemod", "alt ctrl keyboard"),
    ("set-keys-reset", "keys keyboard hotkeys keybindings"),
    ("set-account-add-claude", "login log in sign in api key"),
    ("set-account-add-codex", "login log in sign in"),
    ("set-account-add-opencode", "login log in sign in"),
    ("set-pulse-1", "popup notify"),
    ("set-sounds", "noise chime mute volume"),
    ("set-go-on", "crash continue come back update reboot power"),
    ("set-continue", "reset resume by itself"),
    ("set-awake", "sleep standby power suspend"),
    ("set-ssh-add", "host ssh login key password"),
    ("set-account-signedout", "login log in sign in register"),
    ("set-account-methods", "login log in"),
    ("set-account-logout", "log out logout"),
    ("set-totp", "login 2fa"),
    ("set-update", "upgrade new version"),
    ("set-first-steps", "tutorial onboarding welcome guide"),
];

/// Plain words a page is looked for by and does not say itself.
pub fn page_words(page: &str) -> &'static str {
    match page {
        "Keyboard" => "hotkeys keybindings keyboard shortcuts",
        "Account" => "login log in sign in logout log out sign out",
        "Updates & help" => "about",
        _ => "",
    }
}

/// Row `id` of the table; a page asking for one it lacks is a bug.
pub fn row_of(id: &str) -> &'static Row {
    ROWS.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no Settings row {id}"))
}

/// The settings by their name in the config, each with the row that shows it.
const SETTING_ROWS: [(&str, &str); 30] = [
    ("fontSize", "set-font-size"),
    ("zoomScope", "set-zoom"),
    ("fullscreenWheel", "set-wheel"),
    (crate::terminal_look::FONT_KEY, "set-term-font"),
    (crate::terminal_look::CURSOR_KEY, "set-cursor"),
    (crate::terminal_look::BLINK_KEY, "set-cursor-blink"),
    ("rightClickPaste", "set-right-click"),
    ("autoCopyPaste", "set-autocopy"),
    ("warnMultilinePaste", "set-warn-multiline"),
    ("startCommand", "set-startcmd"),
    ("frameSize", "set-framesize"),
    (crate::cat::KEY, "set-cat"),
    (crate::motion::MODE_KEY, "set-motion"),
    (crate::motion::SPEED_KEY, "set-motion"),
    ("chordHints", "set-chord-hints"),
    ("defaultAgent", "set-default-agent"),
    ("agentChat", "set-agent-chat"),
    ("chatLinks", "set-chat-links"),
    ("chatPages", "set-chat-pages"),
    ("agentTools", "set-agent-tools"),
    (crate::sound::KEY, "set-sounds"),
    ("resumeAgentSessions", "set-resume-sessions"),
    ("goOnAfterRestart", "set-go-on"),
    ("failover", "set-failover"),
    ("continueAtReset", "set-continue"),
    (crate::awake::KEY, "set-awake"),
    ("restorePortForwards", "set-pf-restore"),
    ("discordPresence", "set-discord-presence"),
    ("discordShowWorkspace", "set-discord-workspace"),
    ("discordShowTokens", "set-discord-tokens"),
];

/// What Settings calls the setting `key` of the config; `None` for one no single row shows.
pub fn setting_label(key: &str) -> Option<&'static str> {
    match key {
        "theme" => Some("Theme"),
        "pulse" => Some(NEEDS_YOU),
        "portForwards" => Some(FORWARDS),
        _ => SETTING_ROWS.iter().find(|(k, _)| *k == key).map(|(_, row)| row_of(row).label),
    }
}

/// Whether a word in any of `texts` begins with `query`, ignoring case: "port" is in "Port
/// forwards" and not in "Report". Never for a blank query.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    let begins = |text: &str| {
        let starts = |at: usize| !text[..at].ends_with(char::is_alphanumeric);
        text.match_indices(&query).any(|(at, _)| starts(at))
    };
    !query.is_empty() && texts.iter().any(|t| begins(&t.to_lowercase()))
}

/// The rows `query` finds, the surest first: those whose label holds it, then the line under it,
/// then the row's further words ([`WORDS`]), then its ⓘ; last the ones that hold each of its words
/// somewhere, in their section's title too ("codex account"). Within each in the table's order.
pub fn search(query: &str) -> Vec<&'static Row> {
    let words_of = |r: &Row| WORDS.iter().find(|(id, _)| *id == r.id).map_or("", |(_, w)| *w);
    let rank = |r: &Row| {
        let (desc, tip) = (r.desc.unwrap_or_default(), r.tip.unwrap_or_default());
        let words = || {
            let mut words = query.split_whitespace().peekable();
            let all = [r.section, r.label, desc, tip, words_of(r)];
            words.peek().is_some() && words.all(|word| matches(word, &all))
        };
        Some(match () {
            // What a device syncs is named like the thing itself, which has a place of its own.
            () if r.section == SYNC_AREAS_IN && words() => 4,
            () if matches(query, &[r.label]) => 0,
            () if matches(query, &[desc]) => 1,
            () if matches(query, &[words_of(r)]) => 2,
            () if matches(query, &[tip]) => 3,
            () if words() => 4,
            () => return None,
        })
    };
    let mut found: Vec<_> = ROWS.iter().filter_map(|r| Some((rank(r)?, r))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, r)| r).collect()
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

    #[test]
    fn a_setting_is_called_as_its_row() {
        assert!(
            SETTING_ROWS.iter().all(|(key, row)| setting_label(key) == Some(row_of(row).label))
        );
        assert_eq!(setting_label("fontSize"), Some("Font size"));
        assert_eq!(setting_label("brandNewFlag"), None);
    }

    /// #864: Agent tools' ⓘ says what Ask and Allow do not guard, as the Allow's confirm does.
    #[test]
    fn agent_tools_tip_says_what_ask_and_allow_do_not_guard() {
        let tip = row_of("set-agent-tools").tip.expect("a tip");
        assert!(tip.ends_with(crate::agent_tools::STORED_NOTE), "{tip}");
    }

    /// The leaderboard's data is public, but nothing shows it: nobody is sent to look for a page.
    #[test]
    fn the_leaderboard_switch_promises_no_page() {
        let under = row_of("set-account-leaderboard").desc.expect("a line under it");
        assert!(under.contains("public") && under.contains("no page yet"), "{under}");
        assert!(!under.contains("website"), "{under}");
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
        // Only from a word's start.
        assert!(ids("port").contains(&"set-pf-restore"));
        assert!(!ids("port").contains(&"set-bug-report"), "Report a bug");
        assert!(ids("eport").is_empty());
    }

    /// The words people type for a thing, whatever the app calls it, find it first.
    #[test]
    fn plain_words_find_what_they_mean() {
        for (word, row) in [
            ("dark", "set-theme"),
            ("light", "set-theme"),
            ("colour", "set-theme"),
            ("color", "set-theme"),
            ("font", "set-term-font"),
            ("size", "set-font-size"),
            ("text", "set-font-size"),
            ("sound", "set-sounds"),
            ("dark mode", "set-theme"),
            ("login", "set-account-add-claude"),
            ("log out", "set-account-logout"),
            ("logout", "set-account-logout"),
            ("sign out", "set-account-logout"),
            ("hotkey", "set-keys-reset"),
            ("password", "set-account-methods"),
            ("keyboard", "set-panemod"),
            ("key", "set-panemod"),
            ("update", "set-update"),
            ("port forward", "set-pf-restore"),
        ] {
            assert_eq!(search(word).first().map(|r| r.id), Some(row), "{word}");
        }
        let password = search("password");
        assert!(password.iter().all(|r| r.id != "set-account-signedout"), "it has no password");
        for (id, _) in WORDS {
            row_of(id);
        }
    }

    /// A page that is none anymore, and a row that went into another one, is still found by its old
    /// name, on the page that has it now.
    #[test]
    fn a_former_pages_name_still_finds_its_rows() {
        for (old, page) in [
            ("Claude accounts", "Agents"),
            ("Agent status", "Agents"),
            ("Notifications", "Agents"),
            ("SSH", "Servers"),
            ("Port forwards", "Servers"),
            ("Trunkr account", "Account"),
            ("Sync", "Account"),
            ("Discord", "Account"),
            ("Cat sounds", "Appearance"),
            ("all terminals", "Terminal"),
        ] {
            assert!(search(old).iter().any(|r| r.page == page), "{old} finds nothing on {page}");
        }
    }

    /// An ⓘ says in two sentences what the user can do about it. Agent tools' ends with what it does
    /// not guard, which is there for safety.
    #[test]
    fn an_info_text_is_short() {
        for r in ROWS.iter().filter(|r| r.id != "set-agent-tools") {
            let tip = r.tip.unwrap_or_default();
            let sentences = tip.split(". ").filter(|s| !s.is_empty()).count();
            assert!(sentences <= 2 && tip.len() <= 170, "{}: {tip}", r.id);
        }
    }

    /// The words that left the app (`project`, `tab`, `shortcut` and `agent status` took their place).
    #[test]
    fn the_rows_use_the_apps_words() {
        for r in ROWS {
            let text = [r.label, r.desc.unwrap_or_default(), r.tip.unwrap_or_default()].join(" ");
            for gone in ["workspace", "session", "chord", "pulse", "frame", "in-app"] {
                assert!(!text.to_lowercase().contains(gone), "{}: {gone}", r.id);
            }
        }
    }
}
