//! The smoke-test list (#400, flag `SMOKE_CHECKS`): the checks the panes' agents add through
//! `add_smoke_check`, in one card from the title bar. **Works** ticks one off; **Doesn't
//! work** asks for a short note and passes it to the agent in the check's pane: queued while it
//! works, typed into its prompt for the user to send while it waits there. The rules and the
//! file's JSON are `manifold_core::smoke_checks`'.
//!
//! The list is app-wide ([`SmokeChecks`], a global) and lives in the data folder, never in the
//! config: it does not sync. The page itself is a first cut; its design may change.

use std::path::{Path, PathBuf};

use gpui::{
    App, Context, ElementId, Global, ScrollHandle, Subscription, WeakEntity, Window, actions, div,
    prelude::*, px,
};
use manifold_core::agent_tools::Outcome;
use manifold_core::chrome::tokens;
use manifold_core::clock::epoch_now_ms;
use manifold_core::flags::Flags;
use manifold_core::layout::PaneId;
use manifold_core::smoke_checks::{
    Added, Check, Checks, FILE, Origin, Runs, State, failed_prompt, note_arg,
};
use manifold_pulse::send::{Route, agent_line};
use manifold_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, IconButton, IconKind, Pressed,
    PromptOptions, ScrollArea, Size, Tip, chrome, hsla, open_dialog, prompt, toast, toast_refused,
    toast_result,
};

use super::Workspace;
use super::office::Sent;

actions!(workspace, [OpenSmokeChecks]);

/// The list's name for the mods (`manifold.smokeChecks()`, #1072).
const PART: &str = "smokeChecks";
/// What the agent hears when its check went on the list, or was there already.
pub(super) const ADDED: &str = "Added to the user's smoke-test list.";
pub(super) const ALREADY: &str = "That check is on the user's smoke-test list already.";
/// A note on a check whose pane is gone.
const CLOSED: &str = "Saved. Its pane is closed";
/// An agent pane whose agent takes no prompt now (it works, waits for the user, or ended).
const NOT_READY: &str = "Not sent: the agent isn't ready";
/// Typed into Claude's prompt, its Enter left to the user.
const TYPED: &str = "Typed into the agent's prompt";

/// The list, app-wide, and the file it is saved to (`None`: no data folder, as in the tests).
pub struct SmokeChecks {
    checks: Checks,
    file: Option<PathBuf>,
}

impl Global for SmokeChecks {}

impl SmokeChecks {
    /// The list `file` holds. One that cannot be read as a list (not a list, not UTF-8, locked) is
    /// put aside by `keep_aside` and never saved over: where it cannot be, nothing is saved in
    /// this run.
    fn read(
        mut file: Option<PathBuf>,
        keep_aside: impl Fn(&Path) -> std::io::Result<()>,
    ) -> SmokeChecks {
        let read = match file.as_ref().map(std::fs::read_to_string) {
            None => Ok(Checks::default()),
            Some(Ok(text)) => Checks::parse(&text),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(Checks::default()),
            Some(Err(e)) => Err(e.to_string()),
        };
        let checks = read.unwrap_or_else(|e| {
            log::warn!("{FILE} could not be read ({e}): kept aside, the list starts empty");
            let moved = file.as_deref().map_or(Ok(()), &keep_aside);
            if let Err(e) = moved {
                log::error!("{FILE} could not be kept aside ({e}): nothing is saved over it");
                file = None;
            }
            Checks::default()
        });
        SmokeChecks { checks, file }
    }

    /// The list, read from the data folder the first time: at start under the flag, so the
    /// title bar counts it from the first open.
    pub(super) fn get(cx: &mut App) -> &mut SmokeChecks {
        if !cx.has_global::<SmokeChecks>() {
            let file = crate::config::data_dir(cx).map(|dir| dir.join(FILE));
            let loaded = SmokeChecks::read(file, keep_aside);
            let told = loaded.checks.to_mods();
            cx.set_global(loaded);
            crate::mods::set_part(cx, PART, told);
        }
        cx.global_mut::<SmokeChecks>()
    }

    /// How many checks wait for the user, for the title bar's badge.
    pub fn open_count(cx: &App) -> usize {
        cx.try_global::<SmokeChecks>().map_or(0, |s| s.checks.open_count())
    }

    /// Changes the list with `edit` and saves it; whoever shows it is told.
    fn edit<R>(cx: &mut App, edit: impl FnOnce(&mut Checks) -> R) -> R {
        SmokeChecks::get(cx);
        let (out, told) = cx.update_global::<SmokeChecks, _>(|s, _| {
            let out = edit(&mut s.checks);
            s.save();
            (out, s.checks.to_mods())
        });
        crate::mods::set_part(cx, PART, told);
        out
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        if let Err(e) =
            manifold_config::atomic::write_atomic(file, self.checks.to_text().as_bytes())
        {
            log::error!("{FILE} not saved: {e}");
        }
    }
}

/// Moves an unreadable list aside as `smoke-checks.json.bak`, never over an earlier one.
fn keep_aside(file: &Path) -> std::io::Result<()> {
    std::fs::rename(file, manifold_config::store::backup_path(file, ""))
}

impl Workspace {
    /// `add_smoke_check` from pane `pane`: on the list at once, with where it runs, the pane's
    /// name, its workspace and its branch as they are now.
    pub(super) fn add_smoke_check(
        &mut self,
        pane: PaneId,
        text: &str,
        runs: Runs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Outcome {
        let name = self.pane_label(pane);
        let origin = Origin {
            runs,
            pane: Some(pane),
            pane_name: if name.is_empty() { "Pane".into() } else { name.to_string() },
            workspace: self.tab_index_of_pane(pane).and_then(|i| self.workspace_name(i, cx)),
            branch: self.panes.get(&pane).and_then(|p| p.git.branch()).map(str::to_owned),
        };
        let now = epoch_now_ms();
        match SmokeChecks::edit(cx, |c| c.add(text, origin, now)) {
            Ok(Added::New(_)) => {
                toast(window, cx, "Smoke test added");
                Outcome::ok(ADDED)
            }
            Ok(Added::Already(_)) => Outcome::ok(ALREADY),
            Err(e) => Outcome::error(e),
        }
    }

    /// The list's card (the title bar's "Smoke tests").
    pub(super) fn open_smoke_checks(
        &mut self,
        _: &OpenSmokeChecks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().smoke_checks {
            return;
        }
        SmokeChecks::get(cx);
        let workspace = cx.entity().downgrade();
        let list = cx.new(|cx| SmokeList::new(workspace, false, cx));
        let mut opts =
            DialogOptions::new("Smoke tests", vec![Choice::new("Close", ChoiceKind::Normal, ())]);
        opts.content = Some(list.into());
        opts.width = 520.0;
        open_dialog(window, cx, opts, |_, _, _| {});
    }

    /// The note on a failed check, to the agent in its pane: queued while it works, typed into
    /// its prompt while it waits there; an agent pane's agent takes it as its next prompt when it
    /// is ready. The toast says how it went.
    pub(super) fn send_smoke_note(
        &mut self,
        check: &Check,
        note: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = |p: &PaneId| self.panes.contains_key(p) || self.agents.has(*p);
        let Some(pane) = check.pane.filter(open) else { return toast_refused(window, cx, CLOSED) };
        let Some(line) = agent_line(&failed_prompt(&check.text, note)) else { return };
        if self.agents.has(pane) {
            let sent = self.prompt_agent(pane, &line, cx);
            let said = if sent { Ok(Sent::Typed.words()) } else { Err(NOT_READY) };
            return toast_result(window, cx, said);
        }
        let said = match self.office_route(pane, cx) {
            None => Sent::NoAgent.said(),
            Some(Route::Queue) => {
                let sent = self.queue_line(pane, &line);
                // The pane's queue tag counts it.
                if matches!(sent, Sent::Queued(_)) {
                    self.refresh_queue(pane, cx);
                }
                sent.said()
            }
            // Never with an Enter: the text is partly the agent's, and the last frame of a Claude
            // that ended without a word (Pulse still says ready) looks just like its prompt, over
            // the shell that took the pane back. The user sends it, or sees where it landed.
            Some(Route::Type) => {
                let view = self.panes.get(&pane).map(|p| p.view.read(cx));
                match view.filter(|v| v.shows_claude_composer()) {
                    Some(view) => {
                        view.type_text(&line);
                        Ok(TYPED)
                    }
                    None => Sent::NoPrompt.said(),
                }
            }
        };
        toast_result(window, cx, said);
    }
}

/// The card's content: the checks, newest first. Also a column where a layout places `smoke`
/// (#940).
pub(super) struct SmokeList {
    workspace: WeakEntity<Workspace>,
    scroll: ScrollHandle,
    /// In a layout's column: the list fills it, no cap on its height.
    column: bool,
    _list: Subscription,
}

impl SmokeList {
    fn new(workspace: WeakEntity<Workspace>, column: bool, cx: &mut Context<Self>) -> SmokeList {
        let list = cx.observe_global::<SmokeChecks>(|_, cx| cx.notify());
        SmokeList { workspace, scroll: ScrollHandle::new(), column, _list: list }
    }

    fn row(&self, at: usize, check: &Check, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = *chrome(cx);
        let id = check.id;
        let small = |text: String, colour| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(colour)).child(text)
        };
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.0))
            .child(div().text_color(hsla(t.text)).child(check.text.clone()))
            .child(small(check.detail(), t.text_faint));
        if let (State::Fails, Some(note)) = (check.state, &check.note) {
            // The state stands at the end of the row: the note alone here.
            body = body.child(small(note.clone(), t.danger));
        }
        let ends = match check.state {
            State::Open => div()
                .flex()
                .gap(px(6.0))
                .child(Button::new(("smoke-works", id), "Works").size(Size::Compact).on_press(
                    cx.listener(move |_, _: &Pressed, _, cx| {
                        SmokeChecks::edit(cx, |c| c.works(id));
                    }),
                ))
                .child(
                    Button::new(("smoke-fails", id), "Doesn't work")
                        .size(Size::Compact)
                        .variant(ButtonVariant::Ghost)
                        .on_press(cx.listener(move |list, _: &Pressed, window, cx| {
                            ask_note(list.workspace.clone(), id, window, cx)
                        })),
                ),
            State::Works | State::Fails => {
                let word = if check.state == State::Works { "Works" } else { "Doesn't work" };
                let colour = if check.state == State::Works { t.accent } else { t.danger };
                let reopen = Button::new(("smoke-reopen", id), "Reopen")
                    .variant(ButtonVariant::Text)
                    .on_press(cx.listener(move |_, _: &Pressed, _, cx| {
                        SmokeChecks::edit(cx, |c| c.reopen(id));
                    }));
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(small(word.into(), colour))
                    .child(reopen)
            }
        };
        // In every state: a list an agent filled with open checks is emptied fast too.
        let remove = IconButton::new(
            (ElementId::from("smoke-remove"), id.to_string()),
            IconKind::Nav,
            "\u{2715}",
        )
        .on_press(cx.listener(move |_, _: &Pressed, _, cx| {
            SmokeChecks::edit(cx, |c| c.remove(id));
        }));
        let ends = div().flex().items_center().gap(px(6.0)).child(ends).child(Tip::new(
            ("smoke-remove-tip", id),
            "Remove from the list",
            remove,
        ));
        div()
            .flex()
            .items_start()
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(8.0))
            .when(at > 0, |d| d.border_t_1().border_color(hsla(t.border)))
            .child(body)
            .child(div().flex_none().child(ends))
            .into_any_element()
    }
}

impl Render for SmokeList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let checks: Vec<Check> =
            cx.try_global::<SmokeChecks>().map(|s| s.checks.list().to_vec()).unwrap_or_default();
        let done = checks.iter().filter(|c| c.state != State::Open).count();
        if checks.is_empty() {
            return div()
                .when(self.column, |d| d.p(px(12.0)))
                .when(!self.column, |d| d.mb(px(12.0)))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("No smoke tests yet")
                .into_any_element();
        }
        let rows: Vec<_> = checks.iter().enumerate().map(|(at, c)| self.row(at, c, cx)).collect();
        // A bordered box of rows, as the Worktrees dialog's, scrolling past 360 px; in a column
        // the rows alone, scrolling past its height.
        let area = ScrollArea::new("smoke-list", &self.scroll);
        if self.column {
            let rows = area.children(rows);
            let clear = clear_done(done, cx).map(|c| div().px(px(12.0)).py(px(6.0)).child(c));
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h(px(0.0)).flex().flex_col().child(rows))
                .children(clear)
                .into_any_element();
        }
        let list = div()
            .flex()
            .flex_col()
            .max_h(px(360.0))
            .mb(px(10.0))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(10.0))
            .overflow_hidden()
            .child(area.fit().children(rows));
        let clear = clear_done(done, cx);
        div()
            .flex()
            .flex_col()
            .child(list)
            .child(div().mb(px(12.0)).children(clear))
            .into_any_element()
    }
}

/// Doesn't work: the note first, then the check is marked and the note sent.
fn ask_note(workspace: WeakEntity<Workspace>, id: u64, window: &mut Window, cx: &mut App) {
    let opts = PromptOptions {
        title: "What went wrong?".into(),
        initial: "".into(),
        placeholder: "e.g. the row still wraps".into(),
        ok_label: "Send".into(),
        cancel_label: "Cancel".into(),
        validate: Some(std::rc::Rc::new(|text: &str| {
            note_arg(text).map(|_| ()).map_err(Into::into)
        })),
    };
    prompt(window, cx, opts, move |note, window, cx| {
        let Some(note) = note.and_then(|n| note_arg(&n).ok()) else { return };
        let check = SmokeChecks::edit(cx, |c| {
            c.fails(id, &note);
            c.get(id).cloned()
        });
        let Some(check) = check else { return };
        let _ = workspace.update(cx, |ws, cx| ws.send_smoke_note(&check, &note, window, cx));
    });
}

impl Workspace {
    /// What a mod's click asked of the list (#1072): the same as the list's own buttons. A
    /// "Doesn't work" asks for its note as the list does.
    pub(super) fn smoke_act(
        &mut self,
        act: &str,
        args: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().smoke_checks {
            return;
        }
        let id = args["id"].as_u64().unwrap_or(0);
        match act {
            "smoke.works" => SmokeChecks::edit(cx, |c| c.works(id)),
            "smoke.reopen" => SmokeChecks::edit(cx, |c| c.reopen(id)),
            "smoke.remove" => SmokeChecks::edit(cx, |c| c.remove(id)),
            "smoke.clearDone" => SmokeChecks::edit(cx, |c| c.clear_done() > 0),
            "smoke.fails" if SmokeChecks::get(cx).checks.get(id).is_some() => {
                ask_note(cx.entity().downgrade(), id, window, cx);
                true
            }
            _ => false,
        };
    }
}

/// "Clear done (n)" while `done` checks are ticked off or failed.
fn clear_done(done: usize, cx: &mut Context<SmokeList>) -> Option<Button> {
    (done > 0).then(|| {
        Button::new("smoke-clear", format!("Clear done ({done})"))
            .variant(ButtonVariant::Text)
            .on_press(cx.listener(|_, _: &Pressed, _, cx| {
                SmokeChecks::edit(cx, Checks::clear_done);
            }))
    })
}

impl Workspace {
    /// The smoke-test list where a layout places `smoke` (#940): one view, made on its first draw.
    pub(super) fn render_smoke_column(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let workspace = cx.entity().downgrade();
        let list = self.smoke_list.get_or_init(|| {
            SmokeChecks::get(cx);
            cx.new(|cx| SmokeList::new(workspace, true, cx))
        });
        div()
            .debug_selector(|| "smoke-column".to_owned())
            .size_full()
            .child(list.clone())
            .into_any_element()
    }
}

/// The list of a test, as an agent's call leaves it.
#[cfg(test)]
pub(super) fn checks(cx: &App) -> Vec<Check> {
    cx.try_global::<SmokeChecks>().map(|s| s.checks.list().to_vec()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list file that cannot be read (here: not UTF-8) is kept aside, a second one beside the
    /// first, never over it; where it cannot be moved aside, nothing is saved over it.
    #[test]
    fn a_list_that_cannot_be_read_is_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let add = |s: &mut SmokeChecks| {
            s.checks.add("Open Settings", Origin::default(), 1).unwrap();
            s.save();
        };
        let kept = || {
            let mut kept: Vec<Vec<u8>> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().ends_with(".bak"))
                .map(|p| std::fs::read(p).unwrap())
                .collect();
            kept.sort();
            kept
        };
        let (first, second) = ([0xff, b'1'], [0xff, b'2']);
        std::fs::write(&file, first).unwrap();
        add(&mut SmokeChecks::read(Some(file.clone()), keep_aside));
        assert_eq!(kept(), [first]);
        assert_eq!(SmokeChecks::read(Some(file.clone()), keep_aside).checks.open_count(), 1);
        std::fs::write(&file, second).unwrap();
        add(&mut SmokeChecks::read(Some(file.clone()), keep_aside));
        assert_eq!(kept(), [first, second], "the first copy is still there");
        // It cannot be moved (locked): the broken file stays as it is.
        std::fs::write(&file, first).unwrap();
        let mut locked =
            SmokeChecks::read(Some(file.clone()), |_| Err(std::io::Error::other("locked")));
        add(&mut locked);
        assert_eq!(std::fs::read(&file).unwrap(), first, "saved over");
    }

    /// The list is read when the window opens: the title bar counts it before the card was
    /// ever opened, as after a restart.
    #[gpui::test]
    fn the_open_checks_are_counted_from_the_start(cx: &mut gpui::TestAppContext) {
        if !Flags::this_build().smoke_checks {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut saved = SmokeChecks::read(Some(dir.path().join(FILE)), keep_aside);
        saved.checks.add("a", Origin::default(), 1).unwrap();
        saved.checks.add("b", Origin::default(), 2).unwrap();
        saved.save();
        let config = manifold_config::store::ConfigFile::open(
            &dir.path().join("manifold.config.json"),
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&config.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
        });
        let tabs = manifold_core::layout::Tabs::new(
            &[(1, manifold_core::shell::PaneLaunch::default())],
            1,
        );
        let (_view, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        cx.update(|_, cx| assert_eq!(SmokeChecks::open_count(cx), 2));
    }

    /// #940: WHEN a layout places the smoke tests in the body THEN the list shows there and its
    /// Works marks a check.
    #[gpui::test]
    fn the_smoke_list_shows_in_a_column(cx: &mut gpui::TestAppContext) {
        if !super::super::smoke_checks_offered() {
            return;
        }
        use super::super::areas::tests::{at, draw, use_file, window};
        let (view, cx) = window(cx);
        let added = cx.update(|_, cx| {
            SmokeChecks::edit(cx, |c| c.add("Open Settings", Origin::default(), 1))
        });
        let Ok(Added::New(id)) = added else { panic!("not added: {added:?}") };
        use_file(&view, r#"{"body":{"row":["panes",{"block":"smoke","size":320}]}}"#, cx);
        let works: &'static str = format!("button:smoke-works-{id}").leak();
        let works = at(works, cx).center();
        cx.simulate_click(works, gpui::Modifiers::none());
        draw(cx);
        let state = cx.update(|_, cx| checks(cx).first().map(|c| c.state));
        assert_eq!(state, Some(State::Works));
        assert!(cx.debug_bounds("smoke-column").is_some(), "the column went");
    }
    /// The shipped `manifold-smoke` read into the mods folder of `data`, as a start writes it.
    fn smoke_mod(
        data: &Path,
        cx: &mut gpui::VisualTestContext,
    ) -> std::sync::mpsc::Receiver<manifold_mods::runner::Out> {
        let item = manifold_core::shipped::MODS.iter().find(|m| m.id == MOD).unwrap();
        let file = |name: &str| item.files.iter().find(|(p, _)| *p == name).unwrap().1;
        let mods = [(MOD, file("mod.json"), file("main.js"))];
        cx.update(|_, cx| crate::mods::test_mods(cx, data, &mods))
    }

    const MOD: &str = "manifold-smoke";

    /// #1072: WHEN no layout names `manifold-smoke` THEN it does not run, has no tab of its own
    /// and Settings says it is unused; WHEN the layout in use names it THEN it runs, and stops once the layout drops it.
    #[gpui::test]
    fn the_smoke_mod_runs_only_where_a_layout_names_it(cx: &mut gpui::TestAppContext) {
        use super::super::areas::tests::{draw, use_file, window};
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let _said = smoke_mod(tmp.path(), cx);
        draw(cx);
        let runs = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| crate::mods::test_rights(cx, MOD)).is_some()
        };
        assert!(!runs(cx), "it runs while no layout names it");
        assert!(cx.update(|_, cx| crate::mods::tabs(cx)).is_empty(), "it has a tab");
        let unused = |cx: &mut gpui::VisualTestContext| {
            let list = cx.update(|_, cx| crate::mods::list(cx));
            list.iter().find(|m| m.id == MOD).map(|m| m.unused)
        };
        assert_eq!(unused(cx), Some(true), "Settings offers a switch that cannot hold");
        use_file(&view, r#"{"body":{"row":["panes",{"block":"mod:manifold-smoke"}]}}"#, cx);
        draw(cx);
        assert!(runs(cx), "the layout names it and it does not run");
        assert_eq!(unused(cx), Some(false));
        assert!(cx.update(|_, cx| crate::mods::tabs(cx)).is_empty(), "it has a tab");
        use_file(&view, r#"{"body":{"row":["panes"]}}"#, cx);
        draw(cx);
        assert!(!runs(cx), "it runs on after the layout dropped it");
    }

    /// #1072: WHEN the layout names `manifold-smoke` THEN it lists the checks, each with Works and
    /// Doesn't work; WHEN the user clicks its Works THEN the check is marked as working.
    #[gpui::test]
    fn the_smoke_mod_lists_the_checks_and_its_works_marks_one(cx: &mut gpui::TestAppContext) {
        if !super::super::smoke_checks_offered() {
            return;
        }
        use super::super::areas::tests::{draw, use_file, window};
        use manifold_mods::runner::Out;
        use manifold_mods::view::Node;
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let said = smoke_mod(tmp.path(), cx);
        let added = cx.update(|_, cx| {
            SmokeChecks::edit(cx, |c| c.add("Open Settings", Origin::default(), 1))
        });
        let Ok(Added::New(id)) = added else { panic!("not added: {added:?}") };
        use_file(&view, r#"{"body":{"row":["panes",{"block":"mod:manifold-smoke"}]}}"#, cx);
        draw(cx);
        // The view that lists the check, as the app takes it in.
        fn find<'a>(node: &'a Node, f: &dyn Fn(&Node) -> bool) -> Option<&'a Node> {
            if f(node) {
                return Some(node);
            }
            match node {
                Node::Column(parts) | Node::Row(parts) => parts.iter().find_map(|p| find(p, f)),
                _ => None,
            }
        }
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let shown = loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).expect("the mod showed no list within 20 seconds");
            if let Out::Show(_, node) = &out {
                let node = node.clone();
                cx.update(|_, cx| crate::mods::take_out(out, cx));
                let lists =
                    |n: &Node| matches!(n, Node::Text { text, .. } if text == "Open Settings");
                if find(&node, &lists).is_some() {
                    break node;
                }
            }
        };
        let label =
            |l: &'static str| move |n: &Node| matches!(n, Node::Button { label, .. } if label == l);
        assert!(find(&shown, &label("Doesn't work")).is_some(), "{shown:?}");
        assert!(find(&shown, &label("Works")).is_some(), "{shown:?}");
        // Drawn where the layout puts it; its Works is its third text or button.
        draw(cx);
        let tab = cx.debug_bounds("mod-tab-manifold-smoke").expect("the mod is not drawn");
        let works = cx.debug_bounds("button:mod-manifold-smoke-button-3").expect("no Works");
        assert!(tab.contains(&works.center()), "{tab:?} {works:?}");
        cx.simulate_click(works.center(), gpui::Modifiers::none());
        // The action, then the list as it shows the check now: done, with Reopen.
        let mut reopen = false;
        while !reopen {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).expect("no Reopen within 20 seconds");
            if let Out::Show(_, node) = &out {
                reopen = find(node, &label("Reopen")).is_some();
            }
            cx.update(|_, cx| crate::mods::take_out(out, cx));
            draw(cx);
        }
        let state = cx.update(|_, cx| checks(cx).into_iter().find(|c| c.id == id).map(|c| c.state));
        assert_eq!(state, Some(State::Works));
    }

    /// #1072: WHEN a mod from a link (or the gallery, or another device) asks to mark a check
    /// THEN the check stays as it was: Manifold's actions are for the user's own mods and its
    /// shipped ones.
    #[gpui::test]
    fn someone_elses_mod_cannot_mark_a_check(cx: &mut gpui::TestAppContext) {
        if !super::super::smoke_checks_offered() {
            return;
        }
        use super::super::areas::tests::{draw, window};
        use manifold_mods::runner::Out;
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx) = window(cx);
        let mods = [("ci", r#"{ "name": "CI" }"#, "manifold.show('tick');")];
        let _said = cx.update(|_, cx| crate::mods::test_mods_from(cx, tmp.path(), &mods, "link"));
        let added = cx.update(|_, cx| {
            SmokeChecks::edit(cx, |c| c.add("Open Settings", Origin::default(), 1))
        });
        let Ok(Added::New(id)) = added else { panic!("not added: {added:?}") };
        let run = cx.update(|_, cx| crate::mods::test_run(cx, "ci"));
        let act = Out::Act(format!("ci {run}"), "smoke.works", serde_json::json!({ "id": id }));
        cx.update(|_, cx| crate::mods::take_out(act, cx));
        draw(cx);
        let state = cx.update(|_, cx| checks(cx).into_iter().find(|c| c.id == id).map(|c| c.state));
        assert_eq!(state, Some(State::Open), "someone else's mod marked the check");
    }
}
