//! Quitting (#765, flag `KEEP_TERMINALS`): the terminals in their holders run on without a word,
//! or end with the app, as `settings.keepTerminals` says; where it says to ask, "Keep terminals
//! running?" does, and its Remember makes the answer the setting. At a start, a terminal that runs
//! without a tab gets one.

use gpui::{AppContext, Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use serde_json::json;
use trunkr_core::dialog::Running;
use trunkr_core::keep_terminals::{self, KeepTerminals, keep_question};
use trunkr_core::layout::PaneId;
use trunkr_core::shell::PaneLaunch;
use trunkr_ui::{Checkbox, Choice, ChoiceKind, DialogOptions, open_dialog};

use super::Workspace;
use super::messages::Message;
use crate::holders::Kept;
use crate::pane::Shell;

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
        div().mb(px(16.0)).child(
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
    /// Asks whether the `kept` agents and terminals run on after the quit; `others` (panes outside
    /// a holder) and `unsaved` go anyway, as "Quit Trunkr?" says. Cancel (Esc, the backdrop) keeps
    /// the window; Enter keeps the terminals.
    pub(super) fn ask_keep(
        &mut self,
        kept: Running,
        others: usize,
        unsaved: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quit.keep_asked = true;
        let remember = cx.new(|_| Remember(false));
        let title = if kept.count() == 1 { "Keep it running?" } else { "Keep them running?" };
        let mut opts = DialogOptions::new(
            title,
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, Answer::Cancel),
                Choice::new("End", ChoiceKind::Danger, Answer::End),
                Choice::new("Keep", ChoiceKind::Primary, Answer::Keep),
            ],
        );
        let body = self.with_pending(Some(keep_question(kept, others, unsaved)), cx);
        opts.body = body.map(Into::into);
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
            // The terminals as answered: asked again, only "Quit Trunkr?" comes.
            let keep = if end { KeepTerminals::Never } else { KeepTerminals::Always };
            if self.close_as(Some(keep), window, cx) {
                window.remove_window();
            }
            return;
        }
        self.quit_now(end, cx);
        window.remove_window();
    }

    /// At the start: each holder that runs and that no tab shows (#765: its tab closed while the
    /// app was down, or the session was not saved) comes back in a tab of its own,
    /// under the pane id its shell goes by (`names::PANE_ID_VAR`, its prompt queue's folder)
    /// unless an open pane has that one (#807). What the user is at stays in front; where that is
    /// Home for want of any tab, the terminal is.
    pub(super) fn reopen_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(holders) = self.launcher.holders().cloned() else { return };
        let leaves: Vec<String> =
            self.panes.keys().map(|id| trunkr_core::layout::leaf_id(*id)).collect();
        let lost = holders.lost(&leaves);
        if lost.is_empty() {
            return;
        }
        // Their shells still go by their pane ids: no new pane gets one, also where one of them
        // does not come back.
        self.tabs.reserve_ids(lost.iter().map(String::as_str));
        let nowhere = self.tabs.count() == 0 && self.projects.chosen.is_none();
        // One that is silent takes 5 s: the window goes on meanwhile.
        cx.spawn_in(window, async move |this, cx| {
            let mut back = Vec::new();
            for key in lost {
                let Ok(id) = this.update(cx, |ws, _| ws.tabs.id_for_kept(&key)) else { return };
                let holders = holders.clone();
                let leaf = trunkr_core::layout::leaf_id(id);
                let kept =
                    cx.background_executor().spawn(async move { holders.adopt(&key, &leaf) });
                let Some(kept) = kept.await else { continue };
                let shown = this.update_in(cx, |ws, window, cx| {
                    let shown = ws.show_kept(id, kept, window, cx);
                    if shown && nowhere && back.is_empty() && ws.tabs.count() == 1 {
                        ws.activate(id, window, cx);
                    }
                    shown
                });
                if shown.unwrap_or_default() {
                    back.push(id);
                }
            }
            let Some(&last) = back.last() else { return };
            let _ = this.update(cx, |ws, cx| ws.say(terminals_back(back.len()).pane(last), cx));
        })
        .detach();
    }

    /// `kept` in a tab of its own as pane `id`. Not once the app quits, nor where a tab that came
    /// back meanwhile has that pane: it runs on for the next start.
    fn show_kept(
        &mut self,
        id: PaneId,
        mut kept: Kept,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.quit.under_way || self.panes.contains_key(&id) {
            return false;
        }
        let (tools, account) = (kept.tools.take(), kept.account.take());
        let theme = crate::theme::palette(cx).terminal;
        let Ok(shell) = Shell::kept(kept, None, theme) else { return false };
        let launch = PaneLaunch { cwd: Some(shell.cwd.clone()), account, ..PaneLaunch::default() };
        if let Some(tools) = &tools {
            self.launcher.restore_tools(id, &PaneLaunch::default(), tools);
        }
        self.new_pane(id, shell, launch.clone(), window, cx);
        self.tabs.add_tab(id, &launch);
        cx.notify();
        true
    }

    /// The quit goes ahead: the terminals in their holders end with it when `end`, else run on.
    pub(super) fn quit_now(&mut self, end: bool, cx: &mut Context<Self>) {
        self.quit.under_way = true;
        self.note_end(end, cx);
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
    }
}

/// What the start says of `n` terminals that had no tab.
fn terminals_back(n: usize) -> Message {
    match n {
        1 => Message::news("1 terminal is back", "It had no tab"),
        n => Message::news(format!("{n} terminals are back"), "They had no tab"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle};
    use serde_json::json;
    use trunkr_core::keep_terminals;
    use trunkr_core::layout::{PaneId, Tabs};
    use trunkr_core::shell::PaneLaunch;
    use trunkr_core::window_layout::Block;

    use super::Answer;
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
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
            if let Some(setting) = setting {
                crate::config::set_setting(cx, keep_terminals::KEY, json!(setting));
            }
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=2).map(|id| (id, PaneLaunch::default())).collect();
            let tabs = Tabs::new(&ids);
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
        // A shell starts its program a moment after itself, and until then it runs nothing to ask
        // about.
        let until = Instant::now() + Duration::from_secs(60);
        let runs = |cx: &mut VisualTestContext| {
            let since = Instant::now();
            cx.update(|_, cx| (1..=2).all(|id| view.read(cx).runs_something(id, since, cx)))
        };
        while !runs(cx) {
            assert!(Instant::now() < until, "a shell never started its program");
            std::thread::sleep(Duration::from_millis(20));
        }
        (view, cx)
    }

    /// A shell that runs a program for two minutes at most, ended with its pane.
    fn sleeping() -> Shell {
        shell(if cfg!(windows) {
            &["/c", "ping -n 120 127.0.0.1 >nul"]
        } else {
            // The second command keeps the shell from becoming the first.
            &["-c", "sleep 120; true"]
        })
    }

    /// A shell at its prompt.
    fn idle() -> Shell {
        shell(&[])
    }

    fn shell(args: &[&str]) -> Shell {
        let program = if cfg!(windows) {
            std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()).into()
        } else {
            "/bin/sh".into()
        };
        let args = args.iter().map(|&arg| arg.to_owned()).collect();
        let launch = crate::launch::Launch {
            spec: trunkr_term::SpawnSpec {
                program,
                args,
                cwd: std::env::temp_dir(),
                env: Vec::new(),
            },
            lines: Vec::new(),
            account_error: None,
            ready: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
            start: crate::pane_start::PaneStart::now(),
            after: None,
            far: None,
        };
        Shell::start(
            launch,
            trunkr_core::theme_file::Palette::builtin(trunkr_core::palette::ThemeId::default()),
        )
        .unwrap()
    }

    /// Whether a quit now closes the window at once (`true`) or asks first.
    fn quit(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.should_close(window, cx)))
    }

    /// The setting says "ask": a quit with terminals in their holders asks Keep or End.
    #[gpui::test]
    fn a_quit_asks_where_the_user_wants_to_be_asked(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("ask"), &[1, 2]);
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
            (Answer::Cancel, true, false, Some("ask")),
            (Answer::Keep, false, true, Some("ask")),
            (Answer::Keep, true, true, Some("always")),
            (Answer::End, true, true, Some("never")),
        ];
        for (answer, remembered, quits, saved) in answers {
            let (view, cx) = setup(cx, Some("ask"), &[1, 2]);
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

    /// Nothing chosen, or "always": the terminals run on without a question.
    #[gpui::test]
    fn a_quit_keeps_the_terminals_without_a_word(cx: &mut TestAppContext) {
        for setting in [None, Some("always")] {
            let (view, cx) = setup(cx, setting, &[1, 2]);
            assert!(quit(&view, cx), "nothing else ends: the window goes");
            cx.read(|cx| assert!(view.read(cx).quit.under_way));
        }
    }

    /// Ending a shell that sits at its prompt ends nothing: only what runs something is asked
    /// about.
    #[gpui::test]
    fn a_quit_that_ends_only_idle_shells_asks_nothing(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("never"), &[1, 2]);
        let quits = cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let idle = |id: PaneId| (id, PaneLaunch::default(), idle());
                for (id, launch, shell) in [1, 2].map(idle) {
                    ws.new_pane(id, shell, launch, window, cx);
                }
                ws.should_close(window, cx)
            })
        });
        assert!(quits);
    }

    /// A pane closed right after it opened, its shell not up yet (a computer under load takes
    /// seconds): there is no command in it, so neither closing it nor the quit asks.
    #[gpui::test]
    fn a_shell_that_is_still_starting_is_nothing_to_ask_about(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("never"), &[1, 2]);
        let (starting, _open): (Vec<Shell>, Vec<_>) =
            [1, 2].map(|_| Shell::silent("")).into_iter().unzip();
        let quits = cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                assert_eq!(ws.ends_in(&[1, 2], cx).commands, 2, "what runs is counted");
                for (id, shell) in (1..).zip(starting) {
                    ws.new_pane(id, shell, PaneLaunch::default(), window, cx);
                    assert!(ws.is_live(id));
                }
                assert_eq!(ws.ends_in(&[1, 2], cx).commands, 0);
                ws.should_close(window, cx)
            })
        });
        assert!(quits);
    }

    #[gpui::test]
    fn a_quit_set_to_never_asks_about_what_runs(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("never"), &[1, 2]);
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked));
    }

    #[gpui::test]
    fn a_quit_without_holders_asks_about_what_runs(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[]);
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked));
    }

    /// #809: Never ends the terminals no tab shows too, with none in a tab;
    /// "Quit Trunkr?" counts it among what ends first (#837).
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
        let counted = cx.update(|_, cx| view.read(cx).quit_counts(&[], cx));
        assert_eq!((counted.0.count(), counted.1.count()), (1, 1));
        assert!(!quit(&view, cx), "\"1 terminal will end.\" first");
        cx.update(|_, cx| {
            assert!(view.read(cx).quit.asking && !view.read(cx).quit.keep_asked);
            // Its Quit.
            view.update(cx, |ws, cx| ws.quit_now(true, cx));
        });
        let until = Instant::now() + Duration::from_secs(30);
        while lost.try_wait().unwrap().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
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
        let (kept, all) = cx.update(|_, cx| view.read(cx).quit_counts(&[1, 2], cx));
        (kept.count(), all.count())
    }

    /// X1: the question names agents and terminals apart, as the start's line does.
    #[gpui::test]
    fn the_quit_names_an_agent_as_one(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, Some("ask"), &[1, 2]);
        let info = trunkr_pulse::PulseInfo::done(trunkr_pulse::Agent::Codex);
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
        assert!(!quit(&view, cx));
        let says = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_body(cx));
        assert_eq!(says.as_deref(), Some("1 agent and 1 terminal are running."));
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

        let (view, cx) = setup(cx, Some("ask"), &[]);
        let dir = tempfile::tempdir().unwrap();
        let (_holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-9@1"]);
        assert_eq!(counts(&view, cx), (1, 3));
        assert!(!quit(&view, cx));
        cx.update(|_, cx| assert!(view.read(cx).quit.keep_asked, "asked whether it runs on"));
        reap(stand_ins);
    }

    /// A terminal that comes back without its tab is on the account it was started with, or says
    /// still why it is not, and one that does not answer has its pane all the same.
    #[gpui::test]
    fn a_terminal_without_a_tab_comes_back_on_its_account(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, None, &[]);
        let dir = tempfile::tempdir().unwrap();
        let (holders, stand_ins) = with_holders(&view, cx, dir.path(), &["pane-8", "pane-9"]);
        crate::holders::tests::name_account(&holders, "pane-9", Ok("work"));
        crate::holders::tests::name_account(&holders, "pane-8", Err("Its key is gone"));
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(Default::default()));
            view.update(cx, |ws, cx| ws.reopen_lost(window, cx));
        });
        cx.run_until_parked();
        let back = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 3, "in a tab of its own");
            let of = |pane: &crate::workspace::Pane| {
                assert_eq!(pane.refusal, None);
                (pane.launch.account.clone(), pane.account_error.clone())
            };
            assert_eq!(of(&ws.panes[&9]), (Some("work".into()), None));
            assert_eq!(of(&ws.panes[&8]), (None, Some("Its key is gone".into())));
            [8, 9].map(trunkr_core::layout::leaf_id)
        });
        assert_eq!(holders.running_except(&back).count(), 0, "each holder is its pane's now");
        holders.keep();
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
        assert_eq!(holders.running_except(&ended).count(), 2, "as before");
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().refusal = Some(String::new()))
        });
        let ended = cx.update(|_, cx| view.read(cx).ended_leaves());
        assert_eq!(ended, ["pane-2"]);
        assert_eq!(holders.running_except(&ended).count(), 1, "only pane 1's program ends");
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
        assert_eq!(holders.running_except(&ended).count(), 3, "its program runs: as before");
        end(program);
        assert_eq!(holders.running_except(&ended).count(), 2, "the panes' two");
        reap(stand_ins);
    }

    /// Always with one pane outside a holder: that one is still asked about.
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
        cx.update(trunkr_ui::init);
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

    /// A transfer that runs is named before the quit cancels it, and leaves no part of a file.
    #[gpui::test]
    fn a_quit_names_a_running_transfer_and_ends_it(cx: &mut TestAppContext) {
        use trunkr_sftp::engine::{ConflictAction, Endpoint, Question};
        let (view, _sftp, cx) = with_sftp(cx);
        let [from, to] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        for (dir, text) in [(&from, "new"), (&to, "old")] {
            std::fs::write(dir.path().join("a.txt"), text).unwrap();
        }
        let engine = cx.update(|_, cx| cx.global::<crate::sftp::SftpEngine>().0.clone());
        let end = || {
            let fs = std::sync::Arc::new(trunkr_sftp::LocalFs::default());
            Endpoint { fs, label: "Local".into(), id: "local".into() }
        };
        // It asks about the taken name, and nobody answers.
        let ask = std::sync::Arc::new(|q: Question| {
            while !q.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            (ConflictAction::Cancel, false)
        });
        let source = from.path().join("a.txt").to_string_lossy().into_owned();
        let into = to.path().to_string_lossy().into_owned();
        engine.start(end(), vec![source], end(), into, ask);
        assert!(!quit(&view, cx), "quit without a word");
        let says = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_body(cx));
        assert_eq!(says.as_deref(), Some("A transfer is running and will be cancelled."));
        assert!(engine.is_running(), "cancelled before the answer");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.flush(cx)));
        assert!(!engine.is_running(), "it runs on while the app ends");
        let left: Vec<_> = std::fs::read_dir(to.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "a part of the file stayed");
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
            assert_eq!(asked.as_deref(), Some("Quit Trunkr?"));
            assert!(sftp.read(cx).is_ok(), "the SFTP window went before the answer");
        });
    }

    /// The SFTP browser in a pane of the main window, a file there open and changed.
    fn edited_in_an_sftp_pane(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_block_pane(Block::Sftp, window, cx));
        });
        super::super::areas::tests::draw(cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_view()).expect("the pane's browser");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        sftp.update_in(cx, |w, window, cx| w.edit_for_test(path, window, cx));
        cx.run_until_parked();
        sftp.update(cx, |w, cx| w.type_for_test("x", cx));
    }

    /// #940: a file with unsaved changes in the SFTP browser a pane shows is named before anything
    /// closes, as its window's is.
    #[gpui::test]
    fn a_quit_names_the_sftp_panes_unsaved_file(cx: &mut TestAppContext) {
        let (view, cx) = super::super::areas::tests::window(cx);
        edited_in_an_sftp_pane(&view, cx);
        assert!(!quit(&view, cx), "quit without a word");
        cx.update(|_, cx| assert_eq!(view.read(cx).unsaved_docs(cx), ["notes.txt"]));
    }

    /// Esc in a changed file of the SFTP browser closes nothing and asks nothing; once it is saved,
    /// Esc leads back to the lists.
    #[gpui::test]
    fn esc_in_a_changed_sftp_file_keeps_it_open(cx: &mut TestAppContext) {
        let (view, cx) = super::super::areas::tests::window(cx);
        cx.update(|window, cx| {
            cx.bind_keys(crate::sftp::editor_bindings());
            view.update(cx, |ws, cx| ws.open_block_pane(Block::Sftp, window, cx));
        });
        super::super::areas::tests::draw(cx);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_view()).expect("the pane's browser");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let at = path.to_string_lossy().into_owned();
        sftp.update_in(cx, |w, window, cx| w.edit_for_test(at, window, cx));
        cx.run_until_parked();
        super::super::areas::tests::draw(cx);
        cx.simulate_input("x");
        cx.simulate_keystrokes("escape");
        super::super::areas::tests::draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.unsaved_docs(cx), ["notes.txt"]);
            assert_eq!(ws.overlay.read(cx).top_dialog_title(cx), None);
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" });
        cx.run_until_parked();
        super::super::areas::tests::draw(cx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "xone\n");
        assert!(cx.debug_bounds("sftp-editor-head").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        super::super::areas::tests::draw(cx);
        assert!(cx.debug_bounds("sftp-editor-head").is_none());
    }

    /// #940: the SFTP browser outlives its pane while its editor has unsaved changes, so nothing
    /// typed there is lost.
    #[gpui::test]
    fn an_sftp_editor_with_unsaved_changes_outlives_its_pane(cx: &mut TestAppContext) {
        let (view, cx) = super::super::areas::tests::window(cx);
        edited_in_an_sftp_pane(&view, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.close_pane(ws.active, window, cx));
        });
        super::super::areas::tests::draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).sftp_view().is_some()), "the edit is gone");
        cx.update(|_, cx| assert_eq!(view.read(cx).unsaved_docs(cx), ["notes.txt"]));
    }

    /// #856: the SFTP window stays usable under "Quit Trunkr?": a file changed there while it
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
        let file = trunkr_core::workspace_files::read_file(dir.path(), "a.md").unwrap();
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update(cx, |doc, cx| {
            doc.show(dir.path().to_path_buf(), "a.md".into(), file, cx);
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
}
