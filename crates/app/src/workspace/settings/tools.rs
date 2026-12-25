//! Settings › Agent tools: the switch, which agents get the tools, what each tool may do without a
//! card, and what agents ran over SSH. The sealed Allows live here too.

use gpui::{AnyElement, App, Context, Div, Window, div, prelude::*, px};
use serde_json::{Value, json};
use trunkr_core::agent_tools;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{Button, Size, hsla, toast_refused};

use super::rows::{card, eyebrow, icheck, irow, irow_with, off_while, row, seg};
use super::{SettingsPanel, own_tools, set_setting, setting, setting_value};
use crate::config::keystore;
use crate::workspace::agent_asks;

/// Settings' list of the agent tools (#472): each tool, its plain name, and under it the tool's own
/// name and, short, what it does; "asks" where a card asks the user first whatever the setting
/// (#621, #641: one that can act without a card has Ask and Allow beside it instead).
pub(super) const TOOL_LINES: [(&str, &str, &str); 26] = [
    ("open_folder", "Open a folder", "open_folder \u{b7} Opens a folder in a new tab"),
    (
        "run_in_pane",
        "Run in a pane",
        "run_in_pane \u{b7} Runs a command in a new pane, or one it started",
    ),
    ("read_output", "Read output", "read_output \u{b7} Reads the panes it started"),
    ("open_file", "Open a file", "open_file \u{b7} Shows a file at a line"),
    (
        "open_url",
        "Open a page",
        "open_url \u{b7} Opens a page beside it \u{b7} Allow: pages of this computer",
    ),
    ("read_page", "Read a page", "read_page \u{b7} Reads a page's title, address and console"),
    ("page_picture", "See a page", "page_picture \u{b7} Gets a picture of a page"),
    (
        "name_pane",
        "Name its pane",
        "name_pane \u{b7} Names its own pane \u{b7} asks if you named it",
    ),
    (
        "create_workspace",
        "Create a project",
        "create_workspace \u{b7} Creates a project or saved tab, SSH panes too",
    ),
    (
        "open_workspace",
        "Open a project",
        "open_workspace \u{b7} Opens a project or saved tab by its name",
    ),
    (
        "close_pane",
        "Close a pane",
        "close_pane \u{b7} Closes a pane, one it started after a notice \u{b7} Allow: what it started",
    ),
    ("close_tab", "Close a tab", "close_tab \u{b7} Closes a tab, a saved one too"),
    (
        "start_port_forward",
        "Start a port forward",
        "start_port_forward \u{b7} Switches on a port forward",
    ),
    (
        "stop_port_forward",
        "Stop a port forward",
        "stop_port_forward \u{b7} Switches off a port forward \u{b7} Allow: what it started",
    ),
    (
        "add_port_forward",
        "Add a port forward",
        "add_port_forward \u{b7} Adds a port forward and switches it on \u{b7} always asks",
    ),
    ("hand_off", "Hand off", "hand_off \u{b7} Starts an agent beside it with a brief"),
    (
        "list_ssh_profiles",
        "List SSH profiles",
        "list_ssh_profiles \u{b7} Lists your SSH profiles, no passwords",
    ),
    (
        "ssh_run",
        "Run over SSH",
        "ssh_run \u{b7} Runs a command on an SSH server \u{b7} asks once per pane",
    ),
    (
        "test_ssh_profile",
        "Test an SSH login",
        "test_ssh_profile \u{b7} Logs in to an SSH server and out \u{b7} asks",
    ),
    (
        "add_ssh_profile",
        "Add an SSH profile",
        "add_ssh_profile \u{b7} Adds an SSH profile, no password \u{b7} always asks",
    ),
    (
        "switch_workspace_folder",
        "Move the project",
        "switch_workspace_folder \u{b7} Moves this project to another folder",
    ),
    ("get_context", "Where it is", "get_context \u{b7} Reads its tab, project and folders"),
    (
        "send_to_pane",
        "Send to a helper",
        "send_to_pane \u{b7} Gives an agent it started more work \u{b7} asks for others",
    ),
    (
        "wait_for_pane",
        "Wait for a helper",
        "wait_for_pane \u{b7} Waits until an agent it started is done",
    ),
    ("set_theme", "Switch the theme", "set_theme \u{b7} Switches to a theme file it wrote"),
    ("window_picture", "See the window", "window_picture \u{b7} Gets a picture of this window"),
];

impl SettingsPanel {
    /// The agent tools (#472): the switch, which agents get them, and what they can ask for, each
    /// one that can act without a card with Ask and Allow (#621), set for all of them on top.
    pub(super) fn render_tools(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let on = setting(cx, "agentTools", true);
        // On this device only, never synced (#483).
        let settings = crate::config::settings(cx);
        let [ask, allow] = every_tool(settings);
        let every =
            seg("set-agent-tools-all-seg", &[("Ask", ask), ("Allow", allow)], t, |i, cx| {
                allow_every_tool(cx, i == 1)
            });
        let switch = vec![
            icheck("set-agent-tools", on, |on, window, cx| match on {
                true => set_setting(cx, "agentTools", json!(true)),
                false => own_tools::ask_switch_off(window, cx),
            })
            .into_any_element(),
            off_while(on, irow("set-agent-tools-all", every, t)).into_any_element(),
        ];
        let auto = || {
            div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child("Automatic")
        };
        let (label, line) = match self.codex_former {
            true => ("Update", Some("Codex uses the old app")),
            false => ("Add to Codex", row_of("set-codex").desc),
        };
        let panel = cx.weak_entity();
        let codex = Button::new("set-codex-tools", label).size(Size::Compact).on_press(
            move |_, window, cx| {
                agent_asks::add_to_codex(window, cx);
                let _ = panel.update(cx, |panel, cx| {
                    panel.codex_former = crate::agent_tools::codex_uses_former();
                    cx.notify();
                });
            },
        );
        let agents = vec![
            irow("set-tools-claude", auto(), t),
            irow("set-tools-opencode", auto(), t),
            irow_with("set-codex", line, codex, t),
        ];
        let listed = TOOL_LINES.iter().filter(|(tool, ..)| tool_listed(tool));
        let tools = listed
            .map(|&(tool, name, line)| {
                let choice = has_choice(tool).then(|| {
                    let yes = agent_tools::allowed(settings, tool);
                    trunkr_ui::segmented(
                        tool,
                        &[("Ask", !yes), ("Allow", yes)],
                        t,
                        move |i, w, cx| pick_tool(tool, i == 1, w, cx),
                    )
                });
                let choice =
                    div().debug_selector(move || format!("set-tool-{tool}")).children(choice);
                row(name, Some(line), None, choice, t)
            })
            .collect();
        // What agents ran on the user's servers (#555): after an Allow nothing else shows it.
        let log = cx.try_global::<agent_asks::SshLog>();
        let ran = log.map(|log| log.newest_first()).unwrap_or_default();
        let now = trunkr_core::clock::epoch_now_ms();
        let ran: Vec<AnyElement> = match ran.is_empty() {
            true => vec![row("None since Trunkr started", None, None, div(), t)],
            false => ran.iter().map(|r| ssh_ran_row(r, now, t)).collect(),
        };
        div()
            .child(card(switch, t))
            .child(eyebrow("Agents", false, t))
            .child(off_while(on, card(agents, t)))
            .child(eyebrow("What they can ask for", false, t))
            .child(off_while(on, card(tools, t)))
            .child(eyebrow("Commands they ran over SSH", false, t))
            .child(card(ran, t))
    }
}

/// One command an agent ran over `ssh_run` (#555): its pane and the server, the whole command,
/// a line each, wrapped and never cut, and what came of it, when.
fn ssh_ran_row(ran: &agent_asks::SshLogEntry, now_ms: u64, t: &ChromeTheme) -> AnyElement {
    let lines = ran.command.lines().enumerate().map(|(n, line)| {
        div()
            .debug_selector(move || format!("ssh-ran-line-{n}"))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(line.replace('\t', "    "))
    });
    let when = trunkr_core::home::age(ran.at_ms, now_ms).unwrap_or_default();
    let who = format!("{} \u{2192} {}", ran.pane, ran.server);
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(
            div()
                .min_w(px(0.0))
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(who))
                .children(lines),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(format!("{} \u{b7} {when}", ran.status)),
        )
        .into_any_element()
}

/// Whether every agent tool this build offers with Ask and Allow asks, and whether every one All
/// tools' Allow reaches is allowed (#621): Ask and Allow on top, neither lit while they differ.
/// What only its own Allow lets through counts for Ask, which sets it too, not for Allow, which
/// leaves it (#641).
pub(super) fn every_tool(settings: Option<&Value>) -> [bool; 2] {
    let offered =
        |tools: &'static [&'static str]| tools.iter().copied().filter(|tool| tool_listed(tool));
    let on = |tool: &str| agent_tools::allowed(settings, tool);
    let none = offered(&agent_tools::ALLOWABLE)
        .chain(offered(&agent_tools::ALLOW_ALONE))
        .all(|tool| !on(tool));
    [none, offered(&agent_tools::ALLOWABLE).all(on)]
}

/// Every agent tool asks, or is allowed (#621): what was set for one on its own goes. Allow leaves
/// a tool's sealed Allow as it is (#641, #663).
pub(super) fn allow_every_tool(cx: &mut App, allow: bool) {
    set_setting(cx, agent_tools::ALLOW_ALL, json!(allow));
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(Value::as_object);
    let mut own = own.cloned().unwrap_or_default();
    own.retain(|_, sealed| allow && sealed.is_string());
    set_setting(cx, agent_tools::ALLOWED, Value::Object(own));
}

/// Agent tool `tool` asks, or is allowed, on its own (#621).
pub(super) fn allow_tool(cx: &mut App, tool: &str, allow: bool) {
    set_own(cx, tool, allow.into());
}

/// Agent tool `tool`'s own setting: `false` asks, `true` (or a seal, #641) allows.
pub(super) fn set_own(cx: &mut App, tool: &str, value: Value) {
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(Value::as_object);
    let mut own = own.cloned().unwrap_or_default();
    own.insert(tool.into(), value);
    set_setting(cx, agent_tools::ALLOWED, Value::Object(own));
}

/// Tool `tool`'s own Allow sealed with this device's keystore (#641), as Settings' confirm stores
/// it. None without a keystore.
pub(in crate::workspace) fn seal_allow(tool: &str, cx: &App) -> Option<String> {
    seal(&agent_tools::allow_seal(tool), cx)
}

/// `plain` sealed with this device's keystore, for the config; None without one.
fn seal(plain: &str, cx: &App) -> Option<String> {
    keystore(true, cx)?.encrypt_string(plain).ok()
}

/// Whether `sealed` opens to `plain` with this device's key.
fn opens_to(sealed: &str, plain: &str, cx: &App) -> bool {
    let opened = keystore(false, cx).and_then(|k| k.decrypt_string(sealed).ok());
    opened.is_some_and(|opened| opened.as_str() == plain)
}

/// Whether tool `tool`'s own Allow is the one Settings' confirm gave on this device (#641): it
/// opens with this data folder's key. What an agent wrote into the config opens to nothing (#510).
/// shortcut: a seal read while it held and written back after the user chose Ask counts again;
/// nothing on disk can tell, only a grant kept in memory could (which a restart would drop).
pub(in crate::workspace) fn allow_sealed(tool: &str, cx: &App) -> bool {
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(|m| m.get(tool)?.as_str());
    own.is_some_and(|sealed| opens_to(sealed, &agent_tools::allow_seal(tool), cx))
}

/// Whether an agent's card may log in to every one of `servers` (SSH profile id, how it connects:
/// `ssh::connection_of`) without a click: the user agreed to each, as it connects now, on a card
/// of this device (#663). An agent that edits a profile in the config gets a card again.
pub(in crate::workspace) fn servers_trusted(servers: &[(String, Value)], cx: &App) -> bool {
    let trusted = setting_value(cx, agent_tools::SERVERS);
    servers.iter().all(|(id, connection)| {
        let sealed = trusted.and_then(|m| m.get(id)?.as_str());
        sealed.is_some_and(|s| opens_to(s, &agent_tools::server_seal(id, connection), cx))
    })
}

/// `servers`, agreed to on an agent's card, kept sealed for [`servers_trusted`] (#663).
pub(in crate::workspace) fn trust_servers(servers: &[(String, Value)], cx: &mut App) {
    let new: Vec<_> =
        servers.iter().filter(|s| !servers_trusted(std::slice::from_ref(*s), cx)).collect();
    if new.is_empty() {
        return;
    }
    let trusted = setting_value(cx, agent_tools::SERVERS).and_then(Value::as_object);
    let mut trusted = trusted.cloned().unwrap_or_default();
    for (id, connection) in new {
        let Some(sealed) = seal(&agent_tools::server_seal(id, connection), cx) else { return };
        trusted.insert(id.clone(), sealed.into());
    }
    set_setting(cx, agent_tools::SERVERS, Value::Object(trusted));
}

/// Whether agent tool `tool` has a row here: a tool of this build, and `window_picture` only
/// where the build draws a picture (#1025): no shipped build does yet (#1089), so none shows an
/// Allow for what answers "No picture" either way.
pub(super) fn tool_listed(tool: &str) -> bool {
    let draws = tool != agent_tools::WINDOW_PICTURE || crate::window_picture::BUILT;
    agent_tools::is_tool(tool) && draws
}

/// Whether agent tool `tool`'s row has Ask and Allow (#621, #641): it can act without a card.
pub(super) fn has_choice(tool: &str) -> bool {
    agent_tools::ALLOWABLE.contains(&tool) || agent_tools::ALLOW_ALONE.contains(&tool)
}

/// What an agent then does without a card, for a tool only its own Allow lets through (#641) or
/// whose SSH calls it does (#663): the confirm's title and text.
pub(super) fn allow_warning(tool: &str) -> Option<(&'static str, &'static str)> {
    Some(match tool {
        agent_tools::RUN_IN_PANE => (
            "Run commands without asking?",
            "An agent's commands start at once in a new pane beside it, on your SSH servers too \
             (logged in with what Trunkr keeps): each once you allowed it on a card, until its \
             settings change.",
        ),
        agent_tools::OPEN_WORKSPACE => (
            "Open projects without asking?",
            "An agent can open any of your projects and saved tabs at once, with their SSH panes \
             (logged in with what Trunkr keeps): each server once you allowed it on a card, \
             until its settings change.",
        ),
        agent_tools::CREATE_WORKSPACE => (
            "Create projects without asking?",
            "An agent's project or saved tab is created at once and its panes' commands run, on your SSH \
             servers too (logged in with what Trunkr keeps, each once you allowed it on a \
             card); it syncs to your other devices.",
        ),
        agent_tools::CLOSE_TAB => (
            "Close tabs without asking?",
            "An agent can close any tab at once, a saved one too, with everything running in it, \
             also what it did not start.",
        ),
        agent_tools::START_FORWARD => (
            "Switch on port forwards without asking?",
            "An agent can switch on any of your port forwards at once: it logs in over SSH with \
             what Trunkr keeps, to a server you allowed on a card before.",
        ),
        agent_tools::SWITCH_FOLDER => (
            "Move projects without asking?",
            "An agent can move its project to another folder at once: new tabs and its start \
             commands run there from then on.",
        ),
        agent_tools::WINDOW_PICTURE => (
            "Show the window without asking?",
            "An agent gets a picture of this window at once, with all it shows then: every \
             pane's output, what you type there, and what is open in Settings.",
        ),
        agent_tools::READ_PAGE => (
            "Let agents read pages without asking?",
            "An agent reads any page open in Trunkr, also where you are signed in.",
        ),
        agent_tools::PAGE_PICTURE => (
            "Show pages without asking?",
            "An agent gets a picture of any page open in Trunkr, also where you are signed in.",
        ),
        _ => return None,
    })
}

/// A press on agent tool `tool`'s Ask or Allow. Allow for one only its own Allow lets through
/// asks first, and only the confirm's Allow switches it, sealed (#641); for one whose SSH calls
/// only it does too, and without a keystore it is the plain Allow, which they ignore (#663).
fn pick_tool(tool: &'static str, allow: bool, window: &mut Window, cx: &mut App) {
    let Some((title, body)) = allow_warning(tool).filter(|_| allow) else {
        return allow_tool(cx, tool, allow);
    };
    // Given already: nothing to ask. A plain `true` would drop its seal.
    if allow_sealed(tool, cx) {
        return;
    }
    let body = format!("{body} {}", agent_tools::STORED_NOTE);
    trunkr_ui::confirm(window, cx, title, body, "Allow", "Cancel", move |ok, window, cx| {
        if !ok {
            return;
        }
        match seal_allow(tool, cx) {
            Some(sealed) => set_own(cx, tool, sealed.into()),
            None if agent_tools::SSH_ON_SEAL.contains(&tool) => {
                allow_tool(cx, tool, true);
                toast_refused(window, cx, "SSH still asks: no OS keystore");
            }
            None => toast_refused(window, cx, "Not allowed: no OS keystore"),
        }
    });
}
