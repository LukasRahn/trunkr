//! Settings › Agent tools: the switch, which agents get the tools, what each tool may do without a
//! card, and what agents ran over SSH. The sealed Allows live here too.

use gpui::{AnyElement, App, Context, Div, ElementId, Window, div, prelude::*, px};
use serde_json::{Value, json};
use trunkr_core::agent_tools::{self, InCodex};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::mcp_library::WITHOUT_TOOLS;
use trunkr_ui::{Button, Size, Tip, agree, flash, flash_refused, hsla};

use super::rows::{
    Line, card, heading, icheck, irow, irow_with, note_row, off_while, row_box, spot, value,
};
use super::{Cat, SettingsPanel, page_failed, set_setting, setting, setting_value};
use crate::config::keystore;
use crate::helpers::Program;
use crate::workspace::agent_asks;

/// An agent tool: its own name, its plain one, and what it does.
pub(super) type Tool = (&'static str, &'static str, &'static str);

/// The agent tools (#472), by what they are about. One that can act without a card has Ask and
/// Allow (#621, #641), the others say on their right what goes for them ([`goes_as`]).
pub(super) const TOOL_GROUPS: [(&str, &[Tool]); 6] = [
    (
        "Panes and tabs",
        &[
            (
                "run_in_pane",
                "Run in a pane",
                "Runs a command in a new pane, or in one the agent opened.",
            ),
            ("read_output", "Read output", "Reads the panes the agent opened."),
            ("name_pane", "Name its pane", "Names the agent's own pane. Asks if you named it."),
            ("get_context", "Where it is", "Reads the agent's tab, project and folders."),
            ("open_folder", "Open a folder", "Opens a folder in a new tab."),
            ("close_pane", "Close a pane", "Allow is for panes the agent opened, after a notice."),
            ("close_tab", "Close a tab", "Closes a tab, a saved one too."),
        ],
    ),
    (
        "Files and pages",
        &[
            ("open_file", "Open a file", "Shows a file at a line."),
            (
                "open_url",
                "Open a page",
                concat!("Allow is for pages of ", trunkr_core::here!(), ". Websites ask."),
            ),
            ("show_page", "Show a page of its own", "Shows a page it writes beside its pane."),
            ("read_page", "Read a page", "Reads a page's title, address and console."),
            ("page_picture", "See a page", "Gets a picture of a page."),
        ],
    ),
    (
        "Projects",
        &[
            (
                "list_projects",
                "List your projects",
                "Reads their names and folders, and what runs there.",
            ),
            (
                "create_project",
                "Create a project",
                "Allow is for its own tab and your folders. Clones ask.",
            ),
            (
                "create_worktree",
                "Create a worktree",
                "Creates one in a project, and starts an agent in it.",
            ),
            ("open_workspace", "Open a project", "Opens a project or a saved tab by its name."),
            ("create_workspace", "Save a tab", "Saves a tab with its panes, on a server too."),
            (
                "switch_workspace_folder",
                "Move the project",
                "Moves the agent's project to another folder.",
            ),
        ],
    ),
    (
        "Other agents",
        &[
            ("hand_off", "Hand off", "Starts another agent with a brief."),
            (
                "send_to_pane",
                "Send to a helper",
                "Gives an agent it started more work. Asks for others.",
            ),
            ("wait_for_pane", "Wait for a helper", "Waits until an agent it started is done."),
        ],
    ),
    (
        "Your servers",
        &[
            ("ssh_run", "Run on a server", "Runs a command on one of your servers."),
            ("list_ssh_profiles", "List your servers", "Reads their names, no passwords."),
            ("test_ssh_profile", "Test a login", "Logs in to a server and out again."),
            ("add_ssh_profile", "Add a server", "Adds one, without a password."),
            ("start_port_forward", "Start a port forward", "Switches on a port forward."),
            (
                "stop_port_forward",
                "Stop a port forward",
                "Allow is for those the agent switched on.",
            ),
            ("add_port_forward", "Add a port forward", "Adds one and switches it on."),
        ],
    ),
    (
        "Trunkr's look",
        &[
            ("set_theme", "Switch the theme", "Switches to a theme file the agent wrote."),
            ("window_picture", "See the window", "Gets a picture of this window."),
        ],
    ),
];

/// What goes for a tool without a choice, on its right.
pub(super) fn goes_as(tool: &str) -> &'static str {
    match tool {
        agent_tools::SSH_RUN => "Asks once per pane",
        agent_tools::TEST_SSH | agent_tools::ADD_SSH | agent_tools::ADD_FORWARD => "Always asks",
        _ => "Always allowed",
    }
}

/// The tools of [`TOOL_GROUPS`], one after the other.
pub(super) fn tools() -> impl Iterator<Item = &'static Tool> {
    TOOL_GROUPS.iter().flat_map(|(_, tools)| tools.iter())
}

impl SettingsPanel {
    /// The agent tools (#472): the switch, which agents get them, and what they can ask for, each
    /// one that can act without a card with Ask and Allow (#621), set for all of them on top.
    pub(super) fn render_tools(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let on = setting(cx, "agentTools", true);
        // Without its helper nothing here works, whatever the switch says.
        let gone = Program::Tools.not_working(cx);
        let works = on && gone.is_none();
        // On this device only, never synced (#483).
        let settings = crate::config::settings(cx);
        let [ask, allow] = every_tool(settings);
        let picks = [("Ask", ask), ("Allow", allow)];
        let every = trunkr_ui::segmented(
            "set-agent-tools-all-seg",
            &picks,
            t,
            move |i, window, cx| match (i, allow) {
                (1, false) => ask_allow_most(window, cx),
                (1, true) => {}
                _ => allow_every_tool(cx, false),
            },
        );
        let switch = vec![
            icheck("set-agent-tools", on, |on, window, cx| match on {
                true => set_setting(cx, "agentTools", json!(true)),
                false => ask_switch_off(window, cx),
            })
            .line(gone.clone().map(Line::wrong_whole))
            .into_any_element(),
            off_while(works, irow("set-agent-tools-all", every, t)).into_any_element(),
        ];
        let auto = || value(if gone.is_some() { "Not working" } else { "Automatic" }, t);
        let agents = vec![
            irow("set-tools-claude", auto(), t),
            irow("set-tools-opencode", auto(), t),
            self.codex_row(gone.is_some(), t, cx),
        ];
        let tools = TOOL_GROUPS.iter().filter_map(|(title, tools)| {
            let listed = tools.iter().filter(|(tool, ..)| tool_listed(tool));
            let rows: Vec<AnyElement> = listed.map(|tool| tool_row(*tool, settings, t)).collect();
            let some = !rows.is_empty();
            some.then(|| {
                div().child(heading(*title, false, t)).child(off_while(works, card(rows, t)))
            })
        });
        // What agents ran on the user's servers (#555): after an Allow nothing else shows it.
        let log = cx.try_global::<agent_asks::SshLog>();
        let ran = log.map(|log| log.newest_first()).unwrap_or_default();
        let now = trunkr_core::clock::epoch_now_ms();
        let ran: Vec<AnyElement> = match ran.is_empty() {
            true => vec![note_row("None since Trunkr started.", t)],
            false => ran.iter().map(|r| ssh_ran_row(r, now, t)).collect(),
        };
        div()
            .child(card(switch, t))
            .child(heading("Agents", false, t))
            .child(off_while(works, card(agents, t)))
            .children(tools)
            .child(heading("Commands they ran over SSH", false, t))
            .child(card(ran, t))
    }
}

impl SettingsPanel {
    /// Codex reads its servers from a file of its own: whether the tools are in it, with the click
    /// that puts them there or takes them out. `gone`: there is no helper to name in it.
    fn codex_row(&self, gone: bool, t: &ChromeTheme, cx: &Context<Self>) -> AnyElement {
        let has = self.codex;
        let file = crate::agent_files::shown(cx, "codex").unwrap_or_else(|| "its config".into());
        let line = match has {
            InCodex::Missing => format!("Adds an entry to {file}"),
            InCodex::Old => "Its entry is out of date".into(),
            InCodex::There => format!("Has an entry in {file}"),
        };
        let button = |id: &'static str,
                      label: &'static str,
                      done: &'static str,
                      write: fn(&mut App) -> Result<bool, String>| {
            let panel = cx.weak_entity();
            Button::new(id, label).size(Size::Compact).on_press(move |_, window, cx| {
                match write(cx) {
                    Ok(_) => flash(window, cx, done),
                    Err(why) => page_failed(Cat::Tools.label(), why, window, cx),
                }
                let _ = panel.update(cx, |panel, cx| {
                    panel.codex = crate::agent_tools::codex_tools();
                    cx.notify();
                });
            })
        };
        let add = |label, done, write| button("set-codex-tools", label, done, write).disabled(gone);
        let remove = || {
            let (id, done) = ("set-codex-remove", "Removed: from Codex's next start");
            button(id, "Remove", done, |_| crate::agent_tools::remove_tools_from_codex())
        };
        let right = div().flex().items_center().gap(px(tokens::SPACE_SM));
        let right = match has {
            InCodex::Missing => {
                right.child(add("Add to Codex", "Added: from Codex's next start", |_| {
                    agent_asks::add_to_codex().map(|(changed, _)| changed)
                }))
            }
            InCodex::Old => right.child(remove()).child(add(
                "Update",
                "Updated: from Codex's next start",
                |cx| agent_asks::update_codex(cx).map(|(changed, _)| changed),
            )),
            InCodex::There => right.child(value("Added", t)).child(remove()),
        };
        irow_with("set-codex", Some(line), right, t)
    }
}

/// A tool's row: its plain name, which says on hover what agents call it, what it does, and Ask and
/// Allow for one that can act without a card.
fn tool_row((tool, name, line): Tool, settings: Option<&Value>, t: &ChromeTheme) -> AnyElement {
    let choice = if has_choice(tool) {
        let yes = agent_tools::allowed(settings, tool);
        let picks = [("Ask", !yes), ("Allow", yes)];
        trunkr_ui::segmented(tool, &picks, t, move |i, w, cx| pick_tool(tool, i == 1, w, cx))
            .into_any_element()
    } else {
        value(goes_as(tool), t).into_any_element()
    };
    let called = format!("Agents call it {tool}.");
    let name = Tip::new((ElementId::from(tool), "name"), called, div().child(name));
    let label = div()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(div().flex().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(name))
        .child(
            trunkr_ui::cut_text((ElementId::from(tool), "line"), line)
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim)),
        );
    let choice = div().flex_none().debug_selector(move || format!("set-tool-{tool}")).child(choice);
    spot(tool, row_box().justify_between().child(label).child(choice))
}

/// One command an agent ran over `ssh_run` (#555): its pane and the server, the whole command,
/// a line each, wrapped and never cut, and what came of it, when.
fn ssh_ran_row(ran: &agent_asks::SshLogEntry, now_ms: u64, t: &ChromeTheme) -> AnyElement {
    let lines = ran.command.lines().enumerate().map(|(n, line)| {
        div()
            .debug_selector(move || format!("ssh-ran-line-{n}"))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(line.replace('\t', "    "))
    });
    let when = trunkr_core::home::age(ran.at_ms, now_ms).unwrap_or_default();
    let who = format!("{} \u{2192} {}", ran.pane, ran.server);
    row_box()
        .justify_between()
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
        .child(value(format!("{} \u{b7} {when}", ran.status), t).flex_none())
        .into_any_element()
}

/// Most tools' Allow, once the user agrees: it is many tools at one click.
fn ask_allow_most(window: &mut Window, cx: &mut App) {
    let body = "Agents then run commands in new panes, open files and folders and start other \
        agents at once. Servers, websites, new projects and worktrees still ask.";
    let title = "Allow most tools without asking?";
    agree(window, cx, title, body, "Allow", "Cancel", |yes, _, cx| {
        if yes {
            allow_every_tool(cx, true);
        }
    });
}

/// Switches the agent tools off, once the user agrees.
fn ask_switch_off(window: &mut Window, cx: &mut App) {
    agree(
        window,
        cx,
        "Switch off agent tools?",
        WITHOUT_TOOLS,
        "Switch off",
        "Cancel",
        |off, _, cx| {
            if off {
                set_setting(cx, "agentTools", json!(false));
            }
        },
    );
}

/// Whether every agent tool this build offers with Ask and Allow asks, and whether every one Most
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
/// where the system takes one (#1089): no Allow for what answers "No picture" either way.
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
            "Save tabs without asking?",
            "An agent's saved tab is created at once, with a project where its folder is none, \
             and its panes' commands run, on your SSH servers too (logged in with what Trunkr \
             keeps, each once you allowed it on a card); it syncs to your other devices.",
        ),
        agent_tools::CREATE_PROJECT => (
            "Create projects without asking?",
            "An agent makes its tab, any folder of yours or a new one a project at once; it syncs \
             to your other devices. Cloning a repository still asks, and you alone trust one.",
        ),
        agent_tools::CREATE_WORKTREE => (
            "Create worktrees without asking?",
            "An agent creates branches and worktrees at once, in any project whose repository you \
             trust, and starts other agents in them.",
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
             pane's output and web page, what you type there, and what is open in Settings.",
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
    agree(window, cx, title, body, "Allow", "Cancel", move |ok, window, cx| {
        if !ok {
            return;
        }
        match seal_allow(tool, cx) {
            Some(sealed) => set_own(cx, tool, sealed.into()),
            None if agent_tools::SSH_ON_SEAL.contains(&tool) => {
                allow_tool(cx, tool, true);
                flash_refused(window, cx, "SSH still asks: no secure storage");
            }
            None => flash_refused(window, cx, "Not allowed: no secure storage"),
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::config::setting;
    use crate::helpers::{Gone, Program};
    use crate::workspace::Workspace;
    use crate::workspace::settings::Cat;

    /// #629: the agent tools go only through the question's "Switch off"; Enter and Esc keep them.
    /// Off, the switch brings them back at once.
    #[gpui::test]
    fn the_agent_tools_go_only_through_the_question(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_on(Cat::Tools, window, cx))
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        let toggle = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            let at = cx.debug_bounds("set-agent-tools").expect("its switch").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            draw(cx);
        };
        let asked = |view: &gpui::Entity<Workspace>, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        let on =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| setting(cx, "agentTools", true));
        toggle(cx);
        assert_eq!(asked(&view, cx), 1, "off without a question");
        assert!(on(cx), "off before the answer");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(on(cx), "Esc switched them off");
        toggle(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!on(cx), "Switch off did not");
        toggle(cx);
        assert!(on(cx), "the switch did not bring them back");
    }

    /// Whatever its switch says: without its helper the page says the tools do not work.
    #[gpui::test]
    fn without_the_helper_the_page_says_so(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let mut wrong = |gone: Vec<Program>| {
            cx.update(|window, cx| {
                cx.set_global(Gone(gone));
                view.update(cx, |ws, cx| ws.open_settings_on(Cat::Tools, window, cx));
                window.refresh();
                window.draw(cx).clear(cx);
            });
            // As wide as the row lets it: what to do about it is a sentence.
            cx.debug_bounds("wrong-Agent tools")
                .inspect(|at| assert!(at.size.width > gpui::px(300.0)))
        };
        let mut wrong = |gone| wrong(gone).is_some();
        assert!(!wrong(vec![]));
        assert!(wrong(vec![Program::Tools]));
        assert!(!wrong(vec![Program::Terminals]), "that is the Terminal page's");
    }
}
