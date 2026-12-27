//! The project note on top of the Memory tab: its first lines, a way to write it, and who did last.

use gpui::{
    AnyElement, App, Context, FontWeight, SharedString, WeakEntity, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::workspace_about;
use trunkr_pulse::send::Route;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{Pressed, Tip, chrome, cut_text, hsla, pressable};

use super::super::projects::Level;
use super::super::send::Put;
use super::super::{NewAgent, Workspace};
use super::{NAME, ask_about, changed_line, visible_name};
use crate::agents::found;
use crate::config::AppConfig;
use crate::icons::{self, icon};

/// So many lines of the note are in the card; the whole of it is in the dialog.
const LINES: usize = 5;

/// The agent that writes a note: the one whose prompt can be told on the screen, and which has the
/// tool to save it.
const WRITER: &str = "claude";

/// What a note's writer is asked.
const ASK: &str = "Write this project's note: Claude Code and OpenCode start with it here, Codex \
    has to ask for it. Read the project's README, CLAUDE.md or AGENTS.md and its build files \
    briefly, then save a short overview with your update_workspace_about tool: what the project \
    is, how it is built, tested and released, and where the important things are. Plain \
    sentences, at most 1200 characters, no progress, no to-dos and no secrets. Change nothing \
    else.";

/// The project note the Memory tab shows: that of the project the user is in.
pub(in crate::workspace) struct Note {
    /// The saved entry it is kept with.
    entry: String,
    text: Option<String>,
    /// Who changed it last, and whether it is synced.
    foot: Option<String>,
    /// Who hears it, or why nobody does; and what the tooltip adds.
    hears: (&'static str, &'static str),
    /// An agent here can write it.
    writes: bool,
}

impl Workspace {
    /// The saved entry with the note of the project the user is in, and whether it is held back from
    /// its agents. `None` outside of every project, and in one that is in no list yet.
    fn note_here(&self, cx: &App) -> Option<(String, bool)> {
        let project = self.projects.built.get(self.chosen_spot()?.0)?;
        let own = match self.on_empty_place() {
            true => None,
            false => self.level_of_tab(self.tabs.active_index()).own,
        };
        let level = Level { own, ids: project.entries.clone() };
        match Self::note_entry(&level, cx) {
            Some(entry) => Some((entry, false)),
            None => Some((level.ids.first()?.clone(), true)),
        }
    }

    /// What the Memory tab shows of it.
    pub(in crate::workspace) fn project_note(&self, cx: &App) -> Option<Note> {
        if !Flags::this_build().workspace_about {
            return None;
        }
        let (entry, held) = self.note_here(cx)?;
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let there = self.project_of_entry(&entry)?.server().is_some();
        let tools = self.launcher.agent_tools().is_some_and(|tools| tools.is_on());
        let hears = match () {
            _ if held => (
                "No agent reads it yet",
                "This project came from another account's sync: keep it in Settings, Sync first",
            ),
            _ if there => (
                "Claude reads it at its start",
                "Put on the server when an agent starts there. Other agents do not read it there.",
            ),
            _ if !tools => (
                "Agent tools are off: no agent reads it",
                "Agents read it through Trunkr's agent tools: switch them on in Settings, Agent tools",
            ),
            _ => (
                "Agents start with it, Codex asks",
                "Claude Code and OpenCode start with the note. Codex has to ask for it.",
            ),
        };
        Some(Note {
            text: workspace_about::text(config, &entry).map(str::to_owned),
            foot: changed_line(config, &entry, crate::sync::shown(cx).is_some()),
            hears,
            writes: !held && !there && tools && found(cx).iter().any(|(def, _)| def.id == WRITER),
            entry,
        })
    }

    /// Ctrl+K's "Project note".
    pub(in crate::workspace) fn open_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.note_here(cx) {
            Some((entry, _)) => drop(ask_about(&entry, window, cx)),
            None => trunkr_ui::flash_refused(window, cx, "Open a project first"),
        }
    }

    /// The agent in front writes the project note where it rests at an empty prompt, else a new one
    /// does, in a tab of its own.
    fn let_agent_write(&mut self, entry: &str, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active;
        if self.writes_now(pane, entry, cx)
            && self.deliver(pane, ASK, Put::Send, window, cx).is_ok()
        {
            return self.activate(pane, window, cx);
        }
        let Some(place) = self.chosen_place() else { return };
        let (before, id) = (self.active, Some(WRITER.to_owned()));
        self.new_agent_in(&NewAgent { id, account: None }, Some(place), window, cx);
        // It may not start: the folder is gone, or the agent.
        if self.active != before || !self.panes.contains_key(&before) {
            self.arm_brief(self.active, NAME.to_owned(), ASK.to_owned(), None, cx);
        }
    }

    /// Whether the agent of pane `pane` can write the note of saved entry `entry` right now.
    fn writes_now(&self, pane: trunkr_core::layout::PaneId, entry: &str, cx: &App) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        let rests = self.pane_state(pane, cx) != Some(AgentState::NeedsYou)
            && self.send_route(pane, cx) == Some(Route::Type)
            && !p.view.read(cx).has_draft();
        rests
            && self.agent_of(pane, cx).is_some_and(|def| def.id == WRITER)
            && self.about_entry_of_pane(pane, cx).as_deref() == Some(entry)
    }
}

/// A small button of the card, with an icon before its words.
fn way(
    id: &'static str,
    mark: Option<&'static [u8]>,
    label: &'static str,
    t: &ChromeTheme,
    act: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (fill, over) = (hsla(t.button()), hsla(t.button_hover()));
    let el = div()
        .id(id)
        .debug_selector(move || format!("button:{id}"))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .bg(fill)
        .hover(move |s| s.bg(over))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text))
        .whitespace_nowrap()
        .children(mark.map(|mark| icon(mark, 13.0).text_color(hsla(t.text_dim))))
        .child(label);
    pressable(id, el, tokens::RADIUS_SM, act).into_any_element()
}

/// The card of `note`; its buttons act on `workspace`.
pub(in crate::workspace) fn note_card(
    note: Note,
    workspace: &WeakEntity<Workspace>,
    cx: &App,
) -> AnyElement {
    let t = *chrome(cx);
    let edit = {
        let entry = note.entry.clone();
        move |_: &Pressed, window: &mut Window, cx: &mut App| {
            ask_about(&entry, window, cx);
        }
    };
    let write = {
        let (workspace, entry) = (workspace.clone(), note.entry.clone());
        move |_: &Pressed, window: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |ws, cx| ws.let_agent_write(&entry, window, cx));
        }
    };
    let (hears, more) = note.hears;
    let hears = Tip::new("note-hears", more, SharedString::from(hears))
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_right()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint));
    let head = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(icon(icons::NOTE, 15.0).flex_none().text_color(hsla(t.accent)))
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(NAME))
        .child(hears);
    let words =
        |text: String| div().line_height(px(19.0)).text_size(px(tokens::UI_FONT_SM)).child(text);
    let body = match &note.text {
        None => words("Tell your agents what this project is".into())
            .text_color(hsla(t.text_dim))
            .into_any_element(),
        Some(text) => {
            let first: Vec<String> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(LINES)
                .map(visible_name)
                .collect();
            let text = words(first.join("\n"))
                .text_color(hsla(t.text_dim))
                .line_clamp(LINES)
                .text_ellipsis();
            let text = div()
                .id("note-text")
                .debug_selector(|| "note-text".into())
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .child(text);
            pressable("note-text", text, tokens::RADIUS_XS, edit.clone()).into_any_element()
        }
    };
    let (first, second) = match note.text.is_some() {
        true => ("Edit", "Let an agent update it"),
        false => ("Write it", "Let an agent write it"),
    };
    let ways = div()
        .flex()
        .flex_wrap()
        .gap(px(6.0))
        .child(way("note-edit", None, first, &t, edit))
        .when(note.writes, |d| d.child(way("note-agent", Some(icons::AGENT), second, &t, write)));
    div()
        .debug_selector(|| "project-note".into())
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .mx(px(tokens::SPACE_SM))
        .mb(px(tokens::SPACE_SM))
        .p(px(12.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
        .border_1()
        .border_color(hsla(t.border_soft()))
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .child(head)
        .child(body)
        .child(ways)
        .children(note.foot.map(|foot| {
            cut_text("note-foot", foot)
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::projects::Place;
    use trunkr_core::server_place::ServerPlace;
    use trunkr_core::workspace_about::Changed;

    use super::*;
    use crate::workspace::projects::tests::{change, tab, window};

    /// The card is about the project the user is in: here and on a server, with who hears it, and
    /// with nothing outside of every project.
    #[gpui::test]
    fn the_card_is_about_the_project_the_user_is_in(cx: &mut TestAppContext) {
        let server = ServerPlace::new("p1", "/srv/api").unwrap();
        let grid = json!({"rows": 1, "cols": 1});
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": "/shop", "grid": grid},
            {"id": "api", "name": "API", "rootCwd": "", "grid": grid,
                "server": {"profile": "p1", "folder": "/srv/api"}},
        ]);
        let tabs = vec![tab(1, "1", "/shop", None), tab(2, "2", "/elsewhere", None)];
        let (view, cx) = window(entries, tabs, cx);
        let note = |view: &Entity<Workspace>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).project_note(cx))
        };
        let empty = note(&view, cx).expect("a card");
        assert_eq!((empty.entry.as_str(), empty.text, empty.foot), ("shop", None, None));
        // No helper is beside a test: its agents have no tools.
        assert!(empty.hears.0.starts_with("Agent tools are off") && !empty.writes);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let by =
                    Changed { by: "Claude Code".into(), at: trunkr_core::clock::epoch_now_ms() };
                workspace_about::set(c, "shop", "A shop.", &by)
            })
        });
        let written = note(&view, cx).unwrap();
        assert_eq!(written.text.as_deref(), Some("A shop."));
        let foot = written.foot.unwrap();
        assert!(foot.starts_with("Changed by Claude Code") && !foot.contains("Synced"), "{foot}");
        let synced = cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            changed_line(config, "shop", true).unwrap()
        });
        assert!(synced.ends_with(" \u{b7} Synced"), "{synced}");

        let there = Place::here(&server.text(), &server.text());
        change(&view, cx, |ws, window, cx| ws.show_empty(there, window, cx));
        let there = note(&view, cx).expect("a card for a project on a server");
        assert_eq!((there.entry.as_str(), there.writes), ("api", false));
        assert_eq!(there.hears.0, "Claude reads it at its start");

        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        assert!(note(&view, cx).is_none(), "a tab outside of every project");
    }
}
