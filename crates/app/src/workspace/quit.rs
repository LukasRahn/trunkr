//! "Keep terminals running?" (#765, flag `KEEP_TERMINALS`): a quit
//! with terminals in their holders asks Keep or End, unless `settings.keepTerminals` says; with
//! Remember, the answer becomes the setting.

use gpui::{AppContext, Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use manifold_core::keep_terminals::{self, KeepTerminals, keep_question};
use manifold_core::shell::PaneLaunch;
use manifold_ui::{Checkbox, Choice, ChoiceKind, DialogOptions, open_dialog};
use serde_json::json;

use super::Workspace;

/// What the start's question about terminals without a tab answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lost {
    Later,
    End,
    Reopen,
}

/// What the question's buttons answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Cancel,
    End,
    Keep,
}

/// "Remember" under the question.
struct Remember(bool);

impl Render for Remember {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        div().mb(px(14.0)).child(
            Checkbox::new("quit-remember", self.0).dense().title("Remember").on_toggle(
                move |on, _, cx| {
                    let _ = this.update(cx, |remember, cx| {
                        remember.0 = *on;
                        cx.notify();
                    });
                },
            ),
        )
    }
}

impl Workspace {
    /// Asks whether the `kept` terminals run on after the quit; `others` (sessions outside a
    /// holder) and `unsaved` go anyway, as "Quit Manifold?" says. Cancel (Esc, the backdrop)
    /// keeps the window; Enter keeps the terminals.
    pub(super) fn ask_keep(
        &mut self,
        kept: usize,
        others: usize,
        unsaved: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quit.keep_asked = true;
        let remember = cx.new(|_| Remember(false));
        let mut opts = DialogOptions::new(
            "Keep terminals running?",
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, Answer::Cancel),
                Choice::new("End", ChoiceKind::Danger, Answer::End),
                Choice::new("Keep", ChoiceKind::Primary, Answer::Keep),
            ],
        );
        opts.body = Some(keep_question(kept, others, unsaved).into());
        opts.content = Some(remember.clone().into());
        opts.dismiss = 0;
        opts.focus = 2;
        let this = cx.entity().downgrade();
        open_dialog(window, cx, opts, move |answer, window, cx| {
            let remembered = remember.read(cx).0;
            let _ = this.update(cx, |ws, cx| ws.answer_keep(answer, remembered, window, cx));
        });
    }

    /// The question's answer: Cancel keeps the window; End and Keep quit, and with Remember
    /// become the setting.
    fn answer_keep(
        &mut self,
        answer: Answer,
        remembered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.quit.asking, self.quit.keep_asked) = (false, false);
        let keep = match answer {
            Answer::Cancel => return,
            Answer::End => KeepTerminals::Never,
            Answer::Keep => KeepTerminals::Always,
        };
        if remembered {
            crate::config::set_setting(cx, keep_terminals::KEY, json!(keep.id()));
        }
        self.go_ahead(keep == KeepTerminals::Never, window, cx);
    }

    /// A question's yes: the quit goes ahead, ending the terminals in their holders when `end`.
    /// A document changed in the SFTP window while it was up (it does not hold that window) is
    /// asked about first (#856).
    pub(super) fn go_ahead(&mut self, end: bool, window: &mut Window, cx: &mut Context<Self>) {
        let named = std::mem::take(&mut self.quit.named);
        // shortcut: compared by the names shown, so a second file of a name already named is not
        // asked about again; compare places if two such files ever meet.
        if self.unsaved_docs(cx).iter().any(|doc| !named.contains(doc)) {
            // The terminals as answered: asked again, only "Quit Manifold?" comes.
            let keep = if end { KeepTerminals::Never } else { KeepTerminals::Always };
            if self.close_as(Some(keep), window, cx) {
                window.remove_window();
            }
            return;
        }
        self.quit_now(end, cx);
        window.remove_window();
    }

    /// At the start: holders run that no tab shows (#765: a tab closed while the app was down, or
    /// one that could not be attached to). Asked once per start: Later, End or Reopen, each in a
    /// tab of its own.
    pub(super) fn ask_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(holders) = self.launcher.holders().cloned() else { return };
        let leaves: Vec<String> =
            self.panes.keys().map(|id| manifold_core::layout::leaf_id(*id)).collect();
        let lost = holders.lost(&leaves);
        // Their shells still go by their pane ids: no new pane gets one, whatever the answer.
        self.tabs.reserve_ids(lost.iter().map(String::as_str));
        if lost.is_empty() {
            return;
        }
        let ended = holders.ended(&lost);
        let body = lost_body(lost.len() - ended.min(lost.len()), ended);
        let mut opts = DialogOptions::new(
            "Terminals without a tab",
            vec![
                Choice::new("Later", ChoiceKind::Normal, Lost::Later),
                Choice::new("End", ChoiceKind::Danger, Lost::End),
                Choice::new("Reopen", ChoiceKind::Primary, Lost::Reopen),
            ],
        );
        opts.body = Some(body.into());
        opts.focus = 2;
        let this = cx.entity().downgrade();
        open_dialog(window, cx, opts, move |answer, window, cx| match answer {
            Lost::Later => {}
            Lost::End => holders.end(&lost),
            Lost::Reopen => {
                let _ = this.update(cx, |ws, cx| ws.reopen_lost(&lost, window, cx));
            }
        });
    }

    /// Each of the lost holders `keys` in a tab of its own, the last one active: under the pane
    /// id its shell goes by (`MANIFOLD_PANE_ID`, its prompt queue's folder) unless an open pane
    /// has that one (#807).
    fn reopen_lost(&mut self, keys: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let Some(holders) = self.launcher.holders().cloned() else { return };
        let theme = crate::theme::palette(cx).terminal;
        let mut last = None;
        for key in keys {
            let id = self.tabs.id_for_kept(key);
            let Some(mut kept) = holders.adopt(key, &manifold_core::layout::leaf_id(id)) else {
                continue;
            };
            let tools = kept.tools.take();
            let Ok(shell) = crate::pane::Shell::kept(kept, None, theme) else {
                continue;
            };
            let launch = PaneLaunch { cwd: Some(shell.cwd.clone()), ..PaneLaunch::default() };
            if let Some(tools) = &tools {
                self.launcher.restore_tools(id, &PaneLaunch::default(), tools);
            }
            self.new_pane(id, shell, launch.clone(), window, cx);
            self.tabs.open_tab(id, &launch);
            last = Some(id);
        }
        if let Some(id) = last {
            self.activate(id, window, cx);
        }
        cx.notify();
    }

    /// The quit goes ahead: the terminals in their holders end with it when `end`, else run on.
    pub(super) fn quit_now(&mut self, end: bool, cx: &mut Context<Self>) {
        self.quit.under_way = true;
        self.finish_starts();
        if end && let Some(holders) = self.launcher.holders() {
            holders.end_all();
        }
        self.flush(cx);
        // The SFTP window goes too (#856): left open, it alone keeps the app and its port
        // forwards running, unseen once the main window is gone.
        if let Some(sftp) = self.sftp_window() {
            let _ = sftp.update(cx, |_, window, _| window.remove_window());
        }
        // So do the mods' windows (#1023), for the same reason.
        self.close_mod_windows(cx);
    }
}

/// The start's question about terminals no tab shows (#765): `runs` of them still run, `ended`
/// wait only to show how their program ended (#894), and are called so.
fn lost_body(runs: usize, ended: usize) -> String {
    let terminals =
        |n: usize| if n == 1 { "1 terminal".to_owned() } else { format!("{n} terminals") };
    match (runs, ended) {
        (runs, 0) => {
            format!("{} {} that no tab shows.", terminals(runs), verb(runs, "runs", "run"))
        }
        (0, ended) => {
            format!("{} that no tab shows {} ended.", terminals(ended), verb(ended, "has", "have"))
        }
        (runs, ended) => {
            format!("{} that no tab shows: {runs} running, {ended} ended.", terminals(runs + ended))
        }
    }
}

/// `one` for a count of 1, else `many`.
fn verb(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle};
    use manifold_core::keep_terminals;
    use manifold_core::layout::{PaneId, Tabs};
    use manifold_core::shell::PaneLaunch;
    use serde_json::json;

    use super::{Answer, lost_body};
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use crate::sftp::SftpWindow;
    use crate::workspace::Workspace;

    /// Panes 1 and 2 in one tab, both running (a shell that sleeps, as a pane whose program
    /// ended closes), and `setting` as `settings.keepTerminals`; the panes in `kept` run in
    /// holders.
    fn setup<'a>(
        cx: &'a mut TestAppContext,
        setting: Option<&str>,
        kept: &[PaneId],
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
            if let Some(setting) = setting {
                crate::config::set_setting(cx, keep_terminals::KEY, json!(setting));
            }
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=2).map(|id| (id, PaneLaunch::default())).collect();
            let tabs = Tabs::new(&ids, 1);
            let shells = ids.into_iter().map(|(id, launch)| (id, launch, sleeping())).collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |ws, cx| {
                for id in kept {
                    ws.panes[id].view.update(cx, |pane, _| pane.pretend_on_holder());
                }
            });
        });
        (view, cx)
    }

    /// Panes 1 and 2 in one tab, both running, nothing kept (#1023's terminal menu).
    pub(in crate::workspace) fn two_panes(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = setup(cx, None, &[]);
        super::super::areas::tests::draw(cx);
        (view, cx)
    }

    /// A shell that runs for two minutes at most, ended with its pane.
    fn sleeping() -> Shell {
        let (program, args) = if cfg!(windows) {
            let cmd = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            (cmd.into(), vec!["/c".to_owned(), "ping -n 120 127.0.0.1 >nul".to_owned()])
        } else {
            ("/bin/sh".into(), vec!["-c".to_owned(), "sleep 120".to_owned()])
        };
        let launch = crate::launch::Launch {
            spec: manifold_term::SpawnSpec {
                program,
                args,
                cwd: std::env::temp_dir(),
                env: Vec::new(),
            },
            lines: Vec::new(),
            account_error: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
        };
        Shell::start(
            launch,
            manifold_core::theme_file::Palette::builtin(manifold_core::palette::ThemeId::default()),
        )
        .unwrap()
    }

    /// Whether a quit now closes the window at once (`true`) or asks first.
    fn quit(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.should_close(window, cx)))
    }

    /// #765: a quit with terminals in their holders asks Keep or
    /// End; with Always it keeps them without a word, with Never it asks as before, the
    /// terminals among what ends. Without kept terminals nothing changes.
    #[gpui::test]
    fn a_quit_with_kept_terminals_asks_unless_the_user_chose(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1, 2]);
        assert!(!quit(&view, cx), "asked");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.quit.asking && ws.quit.keep_asked && !ws.quit.under_way);
        });
        assert!(!quit(&view, cx), "a second quit while it asks waits for the answer");
    }

    /// The answers: Cancel keeps the window and saves nothing, Remember ticked or not; Keep and
    /// End quit, and with Remember become `always` and `never`.
    #[gpui::test]
    fn the_answers_quit_and_remember_as_the_user_said(cx: &mut TestAppContext) {
        let answers = [
            (Answer::Cancel, true, false, None),
            (Answer::Keep, false, true, None),
            (Answer::Keep, true, true, Some("always")),
            (Answer::End, true, true, Some("never")),
        ];
        for (answer, remembered, quits, saved) in answers {
            let (view, cx) = setup(cx, None, &[1, 2]);
            assert!(!quit(&view, cx));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.answer_keep(answer, remembered, window, cx))
            });
            // Read from the app: a quit took the window.
            cx.read(|cx| {
                let ws = view.read(cx);
                assert!(!ws.quit.asking && !ws.quit.keep_asked);
                assert_eq!(ws.quit.under_way, quits);
                let setting = crate::config::setting_value(cx, keep_terminals::KEY);
                assert_eq!(setting.and_then(|v| v.as_str()), saved);
            });
        }
    }

    #[gpui::test]
    fn a_quit_set_to_always_keeps_the_terminals_without_a_word(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("always"), &[1, 2]);
        assert!(quit(&view, cx), "nothing else ends: the window goes");
        cx.update(|_, cx| assert!(view.read(cx).quit.under_way));
    }

    #[gpui::test]
    fn a_quit_set_to_never_asks_as_before(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("never"), &[1, 2]);
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked));
    }

    #[gpui::test]
    fn a_quit_without_kept_terminals_asks_as_before(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[]);
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked));
    }

    /// #809: Never ends the terminals no tab shows too (the start's "Later"), with none in a tab;
    /// "Quit Manifold?" counts it among what ends first (#837).
    #[gpui::test]
    fn a_quit_set_to_never_ends_terminals_without_a_tab(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("never"), &[]);
        let dir = tempfile::tempdir().unwrap();
        let holders = crate::holders::tests::fake(dir.path());
        // A program stands in for the holder no tab shows.
        let mut lost = stand_in();
        crate::holders::tests::name_lost(&holders, lost.id());
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.launcher.keep_terminals(Some(holders.clone()));
                // Nothing else runs: only the terminal without a tab ends.
                for pane in ws.panes.values_mut() {
                    pane.refusal = Some(String::new());
                }
            })
        });
        assert_eq!(cx.update(|_, cx| view.read(cx).quit_counts(&[], cx)), (1, 1));
        assert!(!quit(&view, cx), "\"1 running session will be terminated.\" first");
        cx.update(|_, cx| {
            assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked);
            // Its Quit.
            view.update(cx, |ws, cx| ws.quit_now(true, cx));
        });
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while lost.try_wait().unwrap().is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let ended = lost.try_wait().unwrap().is_some();
        let _ = lost.kill();
        let _ = lost.wait();
        assert!(ended, "the terminal without a tab ended with the quit");
        assert_eq!(holders.running(), 0);
    }

    /// A program that stands in for a holder, for a minute at most.
    fn stand_in() -> std::process::Child {
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "60", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            c
        };
        cmd.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    /// Fake holders for the workspace, with a stand-in named as the holder of each of `keys`.
    fn with_holders(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        dir: &std::path::Path,
        keys: &[&str],
    ) -> (std::sync::Arc<crate::holders::Holders>, Vec<std::process::Child>) {
        let holders = crate::holders::tests::fake(dir);
        let stand_ins: Vec<_> = keys
            .iter()
            .map(|key| {
                let child = stand_in();
                crate::holders::tests::name_as(&holders, key, child.id());
                child
            })
            .collect();
        let kept = holders.clone();
        cx.update(|_, cx| view.update(cx, |ws, _| ws.launcher.keep_terminals(Some(kept))));
        (holders, stand_ins)
    }

    fn reap(stand_ins: Vec<std::process::Child>) {
        for mut child in stand_ins {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// What a quit counts of panes 1 and 2: the kept terminals and all that runs.
    fn counts(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> (usize, usize) {
        cx.update(|_, cx| view.read(cx).quit_counts(&[1, 2], cx))
    }

    /// #837: a terminal no tab shows counts among the kept ones and all that runs, as the quit's
    /// End and Never end it too; alone, it is asked about as kept.
    #[gpui::test]
    fn the_quit_counts_a_terminal_no_tab_shows(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1]);
        let dir = tempfile::tempdir().unwrap();
        let (_holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-1", "pane-9@1"]);
        assert_eq!(counts(&view, cx), (2, 3), "pane 1's and the one without a tab");
        reap(stand_ins);

        let (view, cx) = setup(cx, None, &[]);
        let dir = tempfile::tempdir().unwrap();
        let (_holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-9@1"]);
        assert_eq!(counts(&view, cx), (1, 3));
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.keep_asked, "asked whether it runs on"));
        reap(stand_ins);
    }

    /// #837: with every kept terminal in a tab, the quit counts as before.
    #[gpui::test]
    fn the_quit_counts_terminals_in_tabs_as_before(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1, 2]);
        let dir = tempfile::tempdir().unwrap();
        let (_holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-1", "pane-2"]);
        assert_eq!(counts(&view, cx), (2, 2));
        reap(stand_ins);
    }

    /// #837: End all leaves out a pane whose program ended (its holder runs on while the pane
    /// shows its last screen); with none ended it counts every holder, as before.
    #[gpui::test]
    fn end_all_leaves_out_a_pane_whose_program_ended(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1, 2]);
        let dir = tempfile::tempdir().unwrap();
        let keys = ["pane-1", "pane-2"];
        let (holders, stand_ins) = with_holders(&view, cx, dir.path(), &keys);
        let ended = cx.update(|_, cx| view.read(cx).ended_leaves());
        assert!(ended.is_empty());
        assert_eq!(holders.running_except(&ended), 2, "as before");
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().refusal = Some(String::new()))
        });
        let ended = cx.update(|_, cx| view.read(cx).ended_leaves());
        assert_eq!(ended, ["pane-2"]);
        assert_eq!(holders.running_except(&ended), 1, "only pane 1's program ends");
        reap(stand_ins);
    }

    /// A stand-in named as the program of the holder of `key`, which keeps running for a while
    /// after its program ended (#869).
    fn program_of(holders: &crate::holders::Holders, key: &str) -> std::process::Child {
        let program = stand_in();
        crate::holders::tests::name_program(holders, key, program.id());
        program
    }

    /// The program ends; its holder runs on.
    fn end(mut program: std::process::Child) {
        let _ = program.kill();
        let _ = program.wait();
    }

    /// #869: WHEN a terminal without a tab has a program that ended THEN the quit question does
    /// not count it as running. WHEN its program still runs THEN it counts as before.
    #[gpui::test]
    fn the_quit_leaves_out_a_terminal_without_a_tab_whose_program_ended(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1]);
        let dir = tempfile::tempdir().unwrap();
        let (holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-1", "pane-9@1"]);
        let program = program_of(&holders, "pane-9@1");
        assert_eq!(counts(&view, cx), (2, 3), "its program runs: as before");
        end(program);
        assert_eq!(counts(&view, cx), (1, 2), "pane 1's alone");
        reap(stand_ins);
    }

    /// #869: WHEN a terminal without a tab has a program that ended THEN End all does not count
    /// it. WHEN its program still runs THEN End all counts it as before.
    #[gpui::test]
    fn end_all_leaves_out_a_terminal_without_a_tab_whose_program_ended(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[1, 2]);
        let dir = tempfile::tempdir().unwrap();
        let keys = ["pane-1", "pane-2", "pane-9@1"];
        let (holders, stand_ins) = with_holders(&view, cx, dir.path(), &keys);
        let program = program_of(&holders, "pane-9@1");
        let ended = cx.update(|_, cx| view.read(cx).ended_leaves());
        assert_eq!(holders.running_except(&ended), 3, "its program runs: as before");
        end(program);
        assert_eq!(holders.running_except(&ended), 2, "the panes' two");
        reap(stand_ins);
    }

    /// Always with one pane outside a holder (an agent pane): that one is still asked about.
    #[gpui::test]
    fn always_still_asks_about_what_ends_anyway(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("always"), &[1]);
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked));
    }

    /// A window with nothing running, and the SFTP window opened from it.
    fn with_sftp(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, WindowHandle<SftpWindow>, &mut VisualTestContext) {
        cx.update(manifold_ui::init);
        let (view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_sftp_to(None, window, cx)));
        cx.run_until_parked();
        let sftp = cx.update(|_, cx| view.read(cx).sftp_window()).expect("the SFTP window opened");
        (view, sftp, cx)
    }

    /// #856: the quit takes the SFTP window with it, so the app ends with the main window (its
    /// port forwards with it) and the next start opens a main window again.
    #[gpui::test]
    fn a_quit_takes_the_sftp_window_with_it(cx: &mut TestAppContext) {
        let (view, sftp, cx) = with_sftp(cx);
        assert!(quit(&view, cx), "nothing to ask about: the window goes");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| sftp.read(cx).is_err()), "the SFTP window kept the app running");
    }

    /// #856: a file with unsaved changes in the SFTP editor is named before anything closes.
    #[gpui::test]
    fn a_quit_names_the_sftp_editors_unsaved_file_first(cx: &mut TestAppContext) {
        let (view, sftp, cx) = with_sftp(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        cx.update(|_, cx| sftp.update(cx, |w, window, cx| w.edit_for_test(path, window, cx)))
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| sftp.update(cx, |w, _, cx| w.type_for_test("x", cx))).unwrap();
        assert!(!quit(&view, cx), "quit without a word");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.unsaved_docs(cx), ["notes.txt"]);
            let asked = ws.overlay.read(cx).top_dialog_title(cx);
            assert_eq!(asked.as_deref(), Some("Quit Manifold?"));
            assert!(sftp.read(cx).is_ok(), "the SFTP window went before the answer");
        });
    }

    /// #940: a file with unsaved changes in the SFTP browser a layout placed in the main window
    /// is named before anything closes, as its window's is.
    #[gpui::test]
    fn a_quit_names_the_placed_sftp_editors_unsaved_file(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let (view, cx) = super::super::onboarding::bare_window(cx);
        let text = r#"{"body":{"row":["panes",{"block":"sftp","size":500}]}}"#;
        super::super::areas::tests::use_file(&view, text, cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_view()).expect("the browser is placed");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        sftp.update_in(cx, |w, window, cx| w.edit_for_test(path, window, cx));
        cx.run_until_parked();
        sftp.update(cx, |w, cx| w.type_for_test("x", cx));
        assert!(!quit(&view, cx), "quit without a word");
        cx.update(|_, cx| assert_eq!(view.read(cx).unsaved_docs(cx), ["notes.txt"]));
    }

    /// #940: a layout that no longer places the SFTP browser keeps its view while its editor has
    /// unsaved changes, so nothing typed there is lost.
    #[gpui::test]
    fn a_placed_sftp_editor_with_unsaved_changes_outlives_its_place(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let (view, cx) = super::super::onboarding::bare_window(cx);
        let text = r#"{"body":{"row":["panes",{"block":"sftp","size":500}]}}"#;
        super::super::areas::tests::use_file(&view, text, cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_view()).expect("the browser is placed");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        sftp.update_in(cx, |w, window, cx| w.edit_for_test(path, window, cx));
        cx.run_until_parked();
        sftp.update(cx, |w, cx| w.type_for_test("x", cx));
        let other = r#"{"body":{"row":["panes",{"block":"memory","size":300}]}}"#;
        super::super::areas::tests::use_file(&view, other, cx);
        assert!(cx.update(|_, cx| view.read(cx).sftp_view().is_some()), "the edit is gone");
        cx.update(|_, cx| assert_eq!(view.read(cx).unsaved_docs(cx), ["notes.txt"]));
    }

    /// #856: the SFTP window stays usable under "Quit Manifold?": a file changed there while it
    /// is up is asked about before the quit goes ahead.
    #[gpui::test]
    fn a_file_changed_in_the_sftp_window_under_the_question_is_asked_about(
        cx: &mut TestAppContext,
    ) {
        let (view, sftp, cx) = with_sftp(cx);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "one\n").unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, "one\n").unwrap();
        let notes = notes.to_string_lossy().into_owned();
        cx.update(|_, cx| sftp.update(cx, |w, window, cx| w.edit_for_test(notes, window, cx)))
            .unwrap();
        cx.run_until_parked();
        // The question names a document in Files.
        let file = manifold_core::workspace_files::read_file(dir.path(), "a.md").unwrap();
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update_in(cx, |doc, window, cx| {
            doc.show(dir.path().to_path_buf(), "a.md".into(), file, window, cx);
            doc.type_text("x", cx);
        });
        assert!(!quit(&view, cx));
        cx.update(|_, cx| sftp.update(cx, |w, _, cx| w.type_for_test("x", cx))).unwrap();
        // Its Quit, as the answer gives it.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.quit.asking = false;
                ws.go_ahead(false, window, cx);
            })
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.quit.asking && !ws.quit.under_way, "quit past the edit nobody named");
            assert_eq!(ws.quit.named, ["a.md", "notes.txt"]);
            assert!(sftp.read(cx).is_ok());
        });
    }

    /// #894: terminals whose program ended are called ended, not running.
    #[test]
    fn the_starts_question_calls_ended_terminals_ended() {
        assert_eq!(lost_body(1, 0), "1 terminal runs that no tab shows.");
        assert_eq!(lost_body(3, 0), "3 terminals run that no tab shows.");
        assert_eq!(lost_body(0, 1), "1 terminal that no tab shows has ended.");
        assert_eq!(lost_body(0, 2), "2 terminals that no tab shows have ended.");
        assert_eq!(lost_body(1, 1), "2 terminals that no tab shows: 1 running, 1 ended.");
    }
}
