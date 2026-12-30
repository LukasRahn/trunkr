//! A library prompt into a pane (#355): [`trunkr_pulse::prompts`] holds the library, this fills in
//! what only the window knows; it goes to the pane's agent as every text of ours does
//! ([`Workspace::deliver`]), and into a shell as a paste of the user's. The list to pick
//! from (`crate::prompt_list`) opens from a pane's menu ("Prompts…") and by its key
//! (`OpenPrompts`); `UsePrompt` (`--actions`) goes without it.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{
    Action, AnyElement, App, AppContext, ClickEvent, Context, Entity, ScrollHandle, Window,
    actions, div, prelude::*, px,
};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::{self, PaneId};
use trunkr_pulse::prompts::{
    CLIPBOARD, Prompt, SELECTION, agent_text, fill, library_dir, list, mark_used, recent, search,
    text_of, unfilled,
};
use trunkr_pulse::send::Route;
use trunkr_ui::{PickerRow, ScrollArea, flash_refused, hsla};

use super::Workspace;
use super::send::Put;
use crate::pane::clipboard_text;
use crate::prompt_list::{PromptList, PromptListEvent};

// The prompt list for the active pane (#355), by its key.
actions!(workspace, [OpenPrompts]);

/// Uses the prompt `id` in `pane`, or in the active pane.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct UsePrompt {
    pub id: String,
    /// Press Enter too. Only ever reaches Claude Code at its own prompt.
    #[serde(default)]
    pub send: bool,
    /// What the user typed for the prompt's gaps.
    #[serde(default)]
    pub values: HashMap<String, String>,
    /// The pane the prompt list opened for; `None`: the active one.
    #[serde(default)]
    pub pane: Option<PaneId>,
}

impl Workspace {
    pub(super) fn use_prompt(
        &mut self,
        action: &UsePrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = action.pane.unwrap_or_else(|| self.context_pane());
        // A pane torn off into its own window can stay `active`; it is not the one in front here.
        if !self.prompt_pane(pane) {
            // The list's pane closed or left the screen while it was open.
            if action.pane.is_some() {
                flash_refused(window, cx, "Pane not on screen");
            }
            return;
        }
        let Some(view) = self.panes.get(&pane).map(|p| p.view.clone()) else { return };
        let Some(data_dir) = crate::config::data_dir(cx) else { return };
        let Some(body) = text_of(&library_dir(&data_dir), &action.id) else {
            return flash_refused(window, cx, "No such prompt");
        };
        let values = self.prompt_values(pane, &body, &action.values, cx);
        let open = unfilled(&body, &values);
        if !open.is_empty() {
            return flash_refused(window, cx, format!("Fill in {}", open.join(", ")));
        }
        let Some(text) = agent_text(&fill(&body, &values)) else {
            return flash_refused(window, cx, "Nothing to send");
        };
        if self.runs_agent(pane, cx) {
            let send = action.send || self.sends_prompt(pane, cx);
            let put = if send { Put::Send } else { Put::Insert };
            // What went in stands in the pane.
            if let Err(why) = self.deliver(pane, &text, put, window, cx) {
                return flash_refused(window, cx, why);
            }
        } else {
            // The user's own prompt may go into a shell, as a paste of theirs: several lines ask
            // first, and no Enter follows.
            view.update(cx, |view, cx| view.paste_text(text, window, cx));
        }
        // Only now: a prompt that went nowhere must not climb the recent list.
        mark_used(&data_dir, &action.id);
    }

    /// Whether a prompt picked for `pane` is sent at once, not only put into its input: a working
    /// Claude reads it at its next step.
    fn sends_prompt(&self, pane: PaneId, cx: &App) -> bool {
        self.ran_agent(pane, cx) && self.send_route(pane, cx) == Some(Route::Queue)
    }

    /// What an Enter on a prompt without gaps does in `pane`, for its row in the list.
    pub(crate) fn prompt_enter(&self, pane: PaneId, cx: &App) -> &'static str {
        match self.sends_prompt(pane, cx) {
            _ if self.asks_user(pane, cx) => "Not now",
            true => "Send",
            false => "Insert",
        }
    }

    /// Whether a prompt can go to `pane`: a terminal in the tab on screen.
    fn prompt_pane(&self, pane: PaneId) -> bool {
        self.panes_in_front()
            && self.panes.contains_key(&pane)
            && layout::contains(self.tabs.active(), pane)
    }

    /// What the user typed, and the clipboard and the selection for the gaps that want them.
    fn prompt_values(
        &self,
        pane: PaneId,
        body: &str,
        typed: &HashMap<String, String>,
        cx: &App,
    ) -> HashMap<String, String> {
        let mut values = typed.clone();
        for name in unfilled(body, &values) {
            if let Some(text) = self.auto_value(pane, name, cx) {
                values.insert(name.into(), text);
            }
        }
        values
    }

    /// The text that fills the gap `name` by itself: the clipboard's, or what is selected in
    /// `pane`. `None` for any other gap, and for an empty clipboard or no selection.
    fn auto_value(&self, pane: PaneId, name: &str, cx: &App) -> Option<String> {
        match name {
            CLIPBOARD => cx.read_from_clipboard().as_ref().and_then(clipboard_text),
            SELECTION => match self.chat_in(pane, cx) {
                Some(chat) => chat.read(cx).picked(),
                None => self.panes.get(&pane)?.view.read(cx).selection_text(),
            },
            _ => None,
        }
    }

    /// The prompt list's key: the list for the active pane, or closed again while it is open.
    pub(super) fn open_prompts(
        &mut self,
        _: &OpenPrompts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.prompts.is_some() {
            return self.close_prompts(window, cx);
        }
        // Out of a page or a document, which lies over the pane the prompt goes to.
        if !self.panes_in_front() && !self.on_empty_place() && self.tabs.count() > 0 {
            self.side.send_back();
            self.resume(window, cx);
        }
        let pane = self.context_pane();
        if !self.prompt_pane(pane) {
            return flash_refused(window, cx, "Start an agent first");
        }
        self.show_prompts(pane, window, cx);
    }

    /// The prompt list (#355) for `pane`: a pane's "Prompts…" and the list's key.
    pub(super) fn show_prompts(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prompt_pane(pane) {
            return;
        }
        let Some(data_dir) = crate::config::data_dir(cx) else { return };
        // One card over the window at a time; the keyboard goes back where Ctrl+K took it from,
        // so the list gives it back there too.
        if let Some((picker, _)) = self.open.picker.take()
            && let Some(back) = picker.read(cx).focus_before()
        {
            window.focus(&back, cx);
        }
        if let Some((list, _)) = self.open.earlier.take()
            && let Some(back) = list.read(cx).focus_before()
        {
            window.focus(&back, cx);
        }
        let dir = library_dir(&data_dir);
        let auto: HashMap<String, String> = [CLIPBOARD, SELECTION]
            .into_iter()
            .filter_map(|name| Some((name.to_owned(), self.auto_value(pane, name, cx)?)))
            .collect();
        let (this, found) = (cx.entity(), (list(&dir), recent(&data_dir)));
        let view = cx.new(|cx| PromptList::new(pane, &this, dir, found, auto, window, cx));
        let events = cx.subscribe_in(&view, window, Self::prompts_closed);
        self.open.prompts = Some((view, events));
        cx.notify();
    }

    /// Closes the list as Esc does: the keyboard back where it was.
    fn close_prompts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.open.prompts {
            let view = view.clone();
            self.prompts_closed(&view, &PromptListEvent::Closed(None), window, cx);
        }
    }

    /// The list is done: the focus goes back where it was (unless a click outside put it
    /// somewhere else), and a pick goes to its pane.
    pub(super) fn prompts_closed(
        &mut self,
        view: &Entity<PromptList>,
        event: &PromptListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pick = match event {
            PromptListEvent::Closed(pick) => pick.clone(),
            PromptListEvent::Folder(dir) => {
                match std::fs::create_dir_all(dir) {
                    Ok(()) => cx.open_with_system(dir),
                    Err(_) => flash_refused(window, cx, "Could not make the prompts folder"),
                }
                None
            }
        };
        let (view, root) = (view.clone(), self.focus.clone());
        let back = move |window: &Window, cx: &App| {
            let list = view.read(cx);
            list.has_focus(window, cx).then(|| list.focus_before().unwrap_or(root))
        };
        self.open.prompts = None;
        let pick = pick.map(|p| Box::new(p) as Box<dyn Action>);
        self.card_closed(back, pick, window, cx);
    }
}

/// The prompt library in a pane (#940): the prompts as the list orders them with nothing typed,
/// `None` until the column first draws.
#[derive(Default)]
pub(super) struct PromptColumn {
    rows: RefCell<Option<Vec<Prompt>>>,
    scroll: ScrollHandle,
}

impl Workspace {
    /// The library as the column lists it.
    fn read_prompt_rows(cx: &App) -> Vec<Prompt> {
        let Some(data_dir) = crate::config::data_dir(cx) else { return Vec::new() };
        search(list(&library_dir(&data_dir)), "", &recent(&data_dir))
    }

    /// The prompts column: a click puts a prompt into the active pane as the prompt list does,
    /// asking there for its gaps.
    pub(super) fn render_prompts_column(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = self.prompt_column.rows.borrow_mut();
        let prompts = rows.get_or_insert_with(|| Self::read_prompt_rows(cx));
        // shortcut: no watch of the library; it is read again whenever the pointer comes over the
        // column. A folder watch if a prompt not listed yet is ever missed.
        let column = div()
            .id("prompts-column")
            .debug_selector(|| "prompts-column".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .on_hover(cx.listener(|ws, hovered: &bool, _, cx| {
                if *hovered {
                    *ws.prompt_column.rows.get_mut() = Some(Self::read_prompt_rows(cx));
                    cx.notify();
                }
            }));
        if prompts.is_empty() {
            let note = div()
                .p(px(12.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("No prompts yet");
            return column.child(note).into_any_element();
        }
        let items: Vec<AnyElement> = prompts
            .iter()
            .enumerate()
            .map(|(at, prompt)| {
                let first = prompt.body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
                let row = PickerRow::new(("prompts-column-row", at), prompt.title.clone())
                    .path(first.to_owned());
                let id = prompt.id.clone();
                div()
                    .id(("prompts-column-pick", at))
                    .debug_selector(move || format!("prompts-column-row-{at}"))
                    .mx(px(tokens::SPACE_XS))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(t.hover)))
                    .on_click(cx.listener(move |ws, _: &ClickEvent, window, cx| {
                        ws.pick_prompt(&id, window, cx)
                    }))
                    .child(row)
                    .into_any_element()
            })
            .collect();
        column
            .child(
                ScrollArea::new("prompts-column-list", &self.prompt_column.scroll).children(items),
            )
            .into_any_element()
    }

    /// A row of the prompts column: the prompt list for the active pane, on that prompt.
    fn pick_prompt(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.prompt_pane(self.context_pane()) {
            return flash_refused(window, cx, "Pane not on screen");
        }
        self.show_prompts(self.context_pane(), window, cx);
        if let Some((list, _)) = &self.open.prompts {
            list.clone().update(cx, |list, cx| list.pick(id, window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, load_isolated};
    use crate::pane::Shell;
    use gpui::{
        ClipboardEntry, ClipboardItem, Entity, ExternalPaths, TestAppContext, VisualTestContext,
    };
    use serde_json::json;
    use std::cell::Cell;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::Duration;
    use tempfile::TempDir;
    use trunkr_core::layout::{PaneId, Tabs};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::prompts::create;
    use trunkr_pulse::send::SUBMIT_GAP_MS;
    use trunkr_pulse::{Key, PulseInfo, Status};

    const PANE: PaneId = 1;

    /// One pane without a shell, on the data folder `dir`.
    fn setup<'a>(
        dir: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let file = load_isolated(dir);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let none = || "none".to_owned();
            let tabs = Tabs::new(&[(PANE, PaneLaunch::default())]);
            let shell = Shell::start_pane(
                Err(none()),
                Some(none()),
                trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
            )
            .unwrap();
            let shells = vec![(PANE, PaneLaunch::default(), shell)];
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        // Its end sets Exited, so it must be in before a test sets the agent's status (#717).
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    fn save(dir: &Path, body: &str) {
        create(&library_dir(dir), "Fix", body).unwrap();
    }

    fn fix(send: bool, values: &[(&str, &str)]) -> UsePrompt {
        let values = values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        UsePrompt { id: "fix".into(), send, values, pane: None }
    }

    fn set_status(view: &Entity<Workspace>, status: Status, key: Key, cx: &mut VisualTestContext) {
        let info = PulseInfo { status, key: Some(key), ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&PANE].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
    }

    /// Draws Claude Code's composer, as the screen shows it at its prompt (#510).
    fn show_composer(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let rule = "─".repeat(30);
        let screen = format!("\x1b[2J\x1b[H\r\n{rule}\r\n❯ \r\n{rule}");
        cx.update(|_, cx| view.read(cx).panes[&PANE].view.read(cx).feed_output(screen.as_bytes()));
    }

    fn use_it(view: &Entity<Workspace>, action: &UsePrompt, cx: &mut VisualTestContext) {
        view.update_in(cx, |ws, window, cx| ws.use_prompt(action, window, cx));
    }

    /// Past the Enter's gap: whatever was going to be sent has been.
    fn after_the_gap(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(SUBMIT_GAP_MS));
        cx.run_until_parked();
    }

    fn flash_of(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).last_flash().map(|t| t.to_string()))
    }

    /// What the list says an Enter does.
    fn enter_on_a_row(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> &'static str {
        cx.update(|_, cx| view.read(cx).prompt_enter(PANE, cx))
    }

    /// What reached the pane's program since the last call.
    fn sent(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| view.read(cx).panes[&PANE].view.read(cx).take_sent())
    }

    fn dialogs(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    }

    #[gpui::test]
    fn an_open_gap_stops_the_prompt_and_says_which(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{what}} in {{selection}}");
        let (view, cx) = setup(dir.path(), cx);
        use_it(&view, &fix(false, &[]), cx);
        assert_eq!(flash_of(&view, cx).as_deref(), Some("Fill in what, selection"));
        assert!(recent(dir.path()).is_empty(), "nothing was used");
    }

    #[gpui::test]
    fn a_filled_prompt_counts_as_used(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{what}}");
        let (view, cx) = setup(dir.path(), cx);
        use_it(&view, &fix(false, &[("what", "the tests")]), cx);
        assert_eq!(flash_of(&view, cx), None);
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    #[gpui::test]
    fn the_clipboard_fills_its_gap_and_an_empty_one_asks(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{clipboard}}");
        let (view, cx) = setup(dir.path(), cx);
        use_it(&view, &fix(false, &[]), cx);
        assert!(recent(dir.path()).is_empty(), "the clipboard was empty");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("boom".into())));
        use_it(&view, &fix(false, &[]), cx);
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    /// gpui's own `text()` would hand their paths, run together.
    #[gpui::test]
    fn files_on_the_clipboard_are_no_text(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{clipboard}}");
        let (view, cx) = setup(dir.path(), cx);
        let paths = ExternalPaths(["a.txt".into(), "b.txt".into()].into_iter().collect());
        let files = ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(paths)] };
        cx.update(|_, cx| cx.write_to_clipboard(files));
        use_it(&view, &fix(false, &[]), cx);
        assert_eq!(flash_of(&view, cx).as_deref(), Some("Fill in clipboard"));
    }

    #[gpui::test]
    fn a_prompt_that_is_gone_says_so(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        let (view, cx) = setup(dir.path(), cx);
        use_it(&view, &fix(false, &[]), cx);
        assert_eq!(flash_of(&view, cx).as_deref(), Some("No such prompt"));
    }

    #[gpui::test]
    fn an_agent_at_its_prompt_gets_the_enter_after_the_gap(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Idle, Key::Ready, cx);
        show_composer(&view, cx);
        use_it(&view, &fix(true, &[]), cx);
        assert!(!sent(&view, cx).ends_with('\r'), "not before the gap");
        after_the_gap(cx);
        assert_eq!(sent(&view, cx), "\r");
        assert_eq!(flash_of(&view, cx), None, "it stands in the pane");
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    #[gpui::test]
    fn no_send_where_pulse_says_ready_but_no_composer_shows(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Idle, Key::Ready, cx);
        use_it(&view, &fix(true, &[]), cx);
        after_the_gap(cx);
        let said = flash_of(&view, cx).unwrap();
        assert!(said.contains("prompt is not on screen"), "{said}");
        assert!(recent(dir.path()).is_empty(), "a prompt that went nowhere");
    }

    #[gpui::test]
    fn no_enter_for_an_agent_that_asks_since_the_gap(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Idle, Key::Ready, cx);
        show_composer(&view, cx);
        use_it(&view, &fix(true, &[]), cx);
        set_status(&view, Status::Waiting, Key::Input, cx);
        after_the_gap(cx);
        let said = flash_of(&view, cx).unwrap();
        assert!(said.starts_with("Not submitted"), "{said}");
        assert_eq!(sent(&view, cx), "Fix it", "an Enter answered its question");
    }

    #[gpui::test]
    fn without_a_wish_for_enter_nothing_is_sent(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Idle, Key::Ready, cx);
        show_composer(&view, cx);
        assert_eq!(enter_on_a_row(&view, cx), "Insert");
        use_it(&view, &fix(false, &[]), cx);
        after_the_gap(cx);
        assert_eq!(flash_of(&view, cx), None);
        assert_eq!(sent(&view, cx), "Fix it");
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    /// Into a shell it goes as a paste of the user's: several lines ask, and no Enter follows.
    #[gpui::test]
    fn several_lines_for_a_shell_ask_and_get_no_enter(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "one\ntwo");
        let (view, cx) = setup(dir.path(), cx);
        use_it(&view, &fix(true, &[]), cx);
        after_the_gap(cx);
        assert_eq!(dialogs(&view, cx), 1);
        assert_eq!((flash_of(&view, cx), sent(&view, cx)), (None, String::new()));
    }

    #[gpui::test]
    fn an_agent_over_ssh_gets_no_enter(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Idle, Key::Ready, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&PANE).unwrap().launch.ssh = Some(json!({"host": "h"}));
            })
        });
        show_composer(&view, cx);
        use_it(&view, &fix(true, &[]), cx);
        after_the_gap(cx);
        assert_eq!((flash_of(&view, cx), sent(&view, cx)), (None, "Fix it".into()));
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    /// A working agent gets it at once, wished Enter or not.
    #[gpui::test]
    fn a_working_agent_gets_the_prompt_at_once(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Working, Key::Tool, cx);
        show_composer(&view, cx);
        assert_eq!(enter_on_a_row(&view, cx), "Send");
        use_it(&view, &fix(false, &[]), cx);
        after_the_gap(cx);
        assert_eq!((flash_of(&view, cx), sent(&view, cx)), (None, "Fix it\r".into()));
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    #[gpui::test]
    fn a_prompt_for_an_agent_that_asks_says_so_and_does_not_count(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        set_status(&view, Status::Waiting, Key::Input, cx);
        show_composer(&view, cx);
        assert_eq!(enter_on_a_row(&view, cx), "Not now");
        use_it(&view, &fix(true, &[]), cx);
        after_the_gap(cx);
        assert_eq!(flash_of(&view, cx).as_deref(), Some("The agent does not take text now"));
        assert_eq!(sent(&view, cx), "");
        assert!(recent(dir.path()).is_empty(), "nothing was used");
    }

    // The prompt list (#355).

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn list_of(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<PromptList>> {
        cx.update(|_, cx| view.read(cx).open.prompts.as_ref().map(|(list, _)| list.clone()))
    }

    fn open_list(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<PromptList> {
        view.update_in(cx, |ws, window, cx| ws.show_prompts(PANE, window, cx));
        draw(cx);
        list_of(view, cx).expect("the list opened")
    }

    fn type_in(list: &Entity<PromptList>, text: &str, cx: &mut VisualTestContext) {
        list.update_in(cx, |list, _, cx| list.type_text(text, cx));
    }

    fn enter(list: &Entity<PromptList>, cx: &mut VisualTestContext) {
        list.update_in(cx, |list, window, cx| list.submit(window, cx));
        cx.run_until_parked();
    }

    fn titles(list: &Entity<PromptList>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| list.read(cx).titles())
    }

    fn asking(list: &Entity<PromptList>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| list.read(cx).asking())
    }

    /// WHEN the user picks "Prompts…" in a pane's menu THEN the saved prompts' list opens, for
    /// that pane.
    #[gpui::test]
    fn prompts_in_a_panes_menu_open_the_list_for_it(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        let at = gpui::point(gpui::px(0.0), gpui::px(0.0));
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.header_menu_items(PANE, at, cx)));
        let open = items.into_iter().find_map(|item| match item {
            trunkr_ui::MenuItem::Item { label, on_select, .. }
                if label.as_ref() == "Prompts\u{2026}" =>
            {
                Some(on_select)
            }
            _ => None,
        });
        let open = open.expect("the pane's menu has Prompts…");
        cx.update(|window, cx| open(window, cx));
        draw(cx);
        let list = list_of(&view, cx).expect("the list opened");
        assert_eq!(titles(&list, cx), ["Fix"]);
        assert!(
            cx.update(|window, cx| list.read(cx).has_focus(window, cx)),
            "the field has the keys"
        );
    }

    /// WHEN the user presses the prompt list's key THEN the list opens for the active pane; the
    /// same key closes it again.
    #[gpui::test]
    fn the_prompt_key_opens_the_list_and_closes_it(cx: &mut TestAppContext) {
        use trunkr_core::keybindings::Action as KeyAction;
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        let resolved = crate::resolved_bindings(None);
        let key = crate::stroke_of(&resolved, KeyAction::Prompts).expect("a default key");
        cx.update(|window, cx| {
            cx.bind_keys(crate::key_bindings(None));
            cx.bind_keys(crate::prompt_list::bindings(Some(&key)));
            let focus = view.read(cx).panes[&PANE].view.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        });
        draw(cx);
        cx.simulate_keystrokes(&key);
        draw(cx);
        assert!(list_of(&view, cx).is_some(), "{key} opened no list");
        cx.simulate_keystrokes(&key);
        cx.run_until_parked();
        assert!(list_of(&view, cx).is_none(), "{key} did not close the list");
        cx.update(|window, cx| {
            let pane = view.read(cx).panes[&PANE].view.read(cx).focus_handle();
            assert!(pane.is_focused(window), "the keyboard is back in the pane");
        });
    }

    /// WHEN the user types in its field THEN only prompts whose title or tags match are listed;
    /// with nothing typed, the recently used come first.
    #[gpui::test]
    fn the_field_filters_and_the_recent_come_first(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        let lib = library_dir(dir.path());
        create(&lib, "Alpha", "a").unwrap();
        create(&lib, "Beta", "b").unwrap();
        create(&lib, "Gamma", "c").unwrap();
        mark_used(dir.path(), "gamma");
        let (view, cx) = setup(dir.path(), cx);
        let list = open_list(&view, cx);
        assert_eq!(titles(&list, cx)[0], "Gamma", "the recently used first");
        assert_eq!(titles(&list, cx).len(), 3);
        type_in(&list, "bet", cx);
        assert_eq!(titles(&list, cx), ["Beta"]);
        type_in(&list, "zzz", cx);
        assert!(titles(&list, cx).is_empty());
        assert_eq!(cx.update(|_, cx| list.read(cx).note()).unwrap().0, "No match");
    }

    /// WHEN the user picks a prompt THEN its gaps are asked first, in the list's field, and it
    /// goes into the pane as `UsePrompt` delivers it.
    #[gpui::test]
    fn a_picked_prompt_asks_its_gaps_then_goes(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{what}} in {{where}}, {{what}} first");
        let (view, cx) = setup(dir.path(), cx);
        let list = open_list(&view, cx);
        enter(&list, cx);
        assert_eq!(asking(&list, cx).as_deref(), Some("what"));
        let line = cx.update(|_, cx| list.read(cx).note()).unwrap().0;
        assert_eq!(line, "Fill in what (1 of 2)");
        enter(&list, cx);
        assert_eq!(asking(&list, cx).as_deref(), Some("what"), "an empty value asks again");
        type_in(&list, "the tests", cx);
        assert_eq!(titles(&list, cx), ["Fix"], "a gap's value is no search");
        enter(&list, cx);
        assert_eq!(asking(&list, cx).as_deref(), Some("where"));
        assert!(recent(dir.path()).is_empty(), "not before the last gap");
        type_in(&list, "src", cx);
        enter(&list, cx);
        draw(cx);
        cx.run_until_parked();
        assert!(list_of(&view, cx).is_none(), "the list closed");
        assert_eq!(flash_of(&view, cx), None, "nothing refused");
        assert_eq!(recent(dir.path()), ["fix"], "the prompt went into the pane");
    }

    /// What fills itself is not asked for; an empty clipboard is, as any other gap.
    #[gpui::test]
    fn the_clipboard_is_asked_for_only_when_empty(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{clipboard}}");
        let (view, cx) = setup(dir.path(), cx);
        let list = open_list(&view, cx);
        enter(&list, cx);
        assert_eq!(asking(&list, cx).as_deref(), Some("clipboard"));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.close_prompts(window, cx));
            cx.write_to_clipboard(ClipboardItem::new_string("boom".into()));
        });
        cx.run_until_parked();
        let list = open_list(&view, cx);
        enter(&list, cx);
        draw(cx);
        cx.run_until_parked();
        assert!(list_of(&view, cx).is_none(), "it went at once");
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    /// WHEN there are no saved prompts THEN the list says so in one line, with the folder's path
    /// on hover, and Enter or a click on the row under it asks for that folder.
    #[gpui::test]
    fn an_empty_library_says_so_with_its_folder(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        let (view, cx) = setup(dir.path(), cx);
        let list = open_list(&view, cx);
        let (line, tip) = cx.update(|_, cx| list.read(cx).note()).unwrap();
        assert_eq!(line, "No saved prompts");
        let folder = library_dir(dir.path()).display().to_string();
        assert!(tip.contains(&folder), "{tip}");
        assert!(cx.debug_bounds("prompts-folder").is_some(), "no way on");
        // One with no window behind it: a test has no system to open a folder with.
        let (asked, library) = (Rc::new(Cell::new(0)), library_dir(dir.path()));
        let alone = cx.update(|window, cx| {
            let made = (Vec::new(), Vec::new());
            cx.new(|cx| PromptList::new(PANE, &view, library, made, HashMap::new(), window, cx))
        });
        let _events = cx.update(|_, cx| {
            let (asked, folder) = (asked.clone(), library_dir(dir.path()));
            cx.subscribe(&alone, move |_, event, _| {
                assert!(matches!(event, PromptListEvent::Folder(dir) if *dir == folder));
                asked.set(asked.get() + 1);
            })
        });
        enter(&alone, cx);
        type_in(&alone, "fix", cx);
        enter(&alone, cx);
        assert_eq!(asked.get(), 2, "a search in an empty library leads there too");
    }

    /// #746: what filled a gap by itself when the list opened goes with the pick; a
    /// clipboard emptied while the other gaps were typed asks for nothing then.
    #[gpui::test]
    fn what_filled_itself_at_the_open_goes_with_the_pick(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{clipboard}} in {{what}}");
        let (view, cx) = setup(dir.path(), cx);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("boom".into())));
        let list = open_list(&view, cx);
        enter(&list, cx);
        assert_eq!(asking(&list, cx).as_deref(), Some("what"), "the clipboard was not asked");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(String::new())));
        type_in(&list, "src", cx);
        enter(&list, cx);
        draw(cx);
        cx.run_until_parked();
        assert_eq!(flash_of(&view, cx), None, "nothing asked again");
        assert_eq!(recent(dir.path()), ["fix"]);
    }

    /// #746: a pick for a pane no longer on screen says so instead of nothing.
    #[gpui::test]
    fn a_pick_for_a_pane_gone_says_so(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        let gone =
            UsePrompt { id: "fix".into(), send: false, values: HashMap::new(), pane: Some(9) };
        use_it(&view, &gone, cx);
        assert_eq!(flash_of(&view, cx).as_deref(), Some("Pane not on screen"));
        assert!(recent(dir.path()).is_empty());
    }

    /// #746: the list opened over Ctrl+K gives the keyboard back to the pane, where
    /// Ctrl+K took it from, not to the picker that is gone.
    #[gpui::test]
    fn the_list_over_the_picker_gives_the_keyboard_back_to_the_pane(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        let (view, cx) = setup(dir.path(), cx);
        let pane =
            cx.update(|_, cx| view.read(cx).panes[&PANE].view.read(cx).focus_handle().clone());
        cx.update(|window, cx| window.focus(&pane, cx));
        view.update_in(cx, |ws, window, cx| {
            ws.open_picker(&crate::workspace::OpenPicker::default(), window, cx)
        });
        let list = open_list(&view, cx);
        cx.update(|_, cx| assert!(view.read(cx).open.picker.is_none(), "one card at a time"));
        list.update_in(cx, |list, window, cx| list.dismiss(&crate::picker::Dismiss, window, cx));
        cx.run_until_parked();
        cx.update(|window, _| assert!(pane.is_focused(window), "the keyboard is not in the pane"));
    }

    /// The prompts in a pane beside the terminal (#940).
    fn place_prompts(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(800.0)));
        let block = trunkr_core::window_layout::Block::Prompts;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(block, window, cx)));
        draw(cx);
    }

    /// #940: a prompt clicked in a Prompts pane asks for its gaps and goes into the terminal beside
    /// it, not into the Prompts pane the click made active.
    #[gpui::test]
    fn a_prompt_clicked_in_a_prompts_pane_goes_to_the_terminal(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix {{what}}");
        let (view, cx) = setup(dir.path(), cx);
        place_prompts(&view, cx);
        let row = cx.debug_bounds("prompts-column-row-0").expect("the prompt is in the pane");
        cx.simulate_click(row.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(flash_of(&view, cx), None, "the click was refused");
        let list = list_of(&view, cx).expect("the list opened");
        assert_eq!(asking(&list, cx).as_deref(), Some("what"));
        type_in(&list, "the tests", cx);
        enter(&list, cx);
        draw(cx);
        assert_eq!(flash_of(&view, cx), None, "nothing refused");
        assert_eq!(recent(dir.path()), ["fix"], "the prompt went nowhere");
    }

    /// #940: with no pane on screen to take it (a document over the panes), a picked prompt says
    /// so and opens nothing.
    #[gpui::test]
    fn a_prompt_clicked_with_no_pane_on_screen_is_refused(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        save(dir.path(), "Fix it");
        let (view, cx) = setup(dir.path(), cx);
        // From the pane's keys up to the workspace.
        let pane =
            cx.update(|_, cx| view.read(cx).panes[&PANE].view.read(cx).focus_handle().clone());
        cx.update(|window, cx| window.focus(&pane, cx));
        cx.dispatch_action(crate::workspace::side_panel::OpenTestDoc);
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).side.front().is_some(), "no document in front"));
        view.update_in(cx, |ws, window, cx| ws.pick_prompt("fix", window, cx));
        draw(cx);
        assert!(list_of(&view, cx).is_none(), "the list opened");
        assert_eq!(flash_of(&view, cx).as_deref(), Some("Pane not on screen"));
        assert!(recent(dir.path()).is_empty());
    }

    /// #940: a prompt saved while the column shows is listed once the pointer comes over it.
    #[gpui::test]
    fn the_prompts_column_reads_the_library_again(cx: &mut TestAppContext) {
        let dir = TempDir::new().unwrap();
        let (view, cx) = setup(dir.path(), cx);
        place_prompts(&view, cx);
        assert!(cx.debug_bounds("prompts-column-row-0").is_none(), "a prompt in no library");
        save(dir.path(), "Fix it");
        let column = cx.debug_bounds("prompts-column").expect("the column is drawn");
        cx.simulate_mouse_move(column.center(), None, gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("prompts-column-row-0").is_some(), "the new prompt is missing");
    }
}
