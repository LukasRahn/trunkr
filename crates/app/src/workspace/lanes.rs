//! Agent lanes: one task and a count become N panes, each on a git worktree and branch of its own
//! (`mani/<slug>`), opened as a grid in a new tab, and the Claude lanes get the task typed in once
//! their agent reports ready (Electron's `lane-dialog.ts`, `lane-launch.ts` and the lane side of
//! `task-brief.ts` at 1d9af70f). The rules are `manifold_core::lanes`'; "Agent lanes…" in the git
//! badge's menu opens the dialog.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, Focusable, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use manifold_core::chrome::tokens;
use manifold_core::lanes::{
    LANE_AGENT_CHOICES, LaunchPlan, MAX_LANES, MadeLane, add_lane_worktrees, lane_cells, lane_grid,
    lanes_ready_toast, plan_for, preview_line,
};
use manifold_core::layout::PaneId;
use manifold_pulse::Key;
use manifold_pulse::send::{Route, SUBMIT_GAP_MS, agent_line, agent_route};
use manifold_ui::{
    Choice, ChoiceKind, DialogOptions, Select, SelectEvent, Size, TextField, TextFieldEvent,
    TextFieldOptions, chrome, hsla, info_tip, mono_ms, open_dialog, toast, toast_refused,
};

use super::Workspace;

/// How often a waiting lane task looks at its pane, and how long it waits for the agent: Claude
/// Code asks whether to trust the new folder first, so minutes (`BRIEF_TICK_MS`, `BRIEF_WAIT_MS`).
const BRIEF_TICK: Duration = Duration::from_secs(1);
const BRIEF_WAIT_MS: u64 = 10 * 60_000;
/// What the launch toast adds when Claude lanes were asked for but Pulse is off.
const PULSE_OFF: &str = "Pulse off, task not typed";
/// What the dialog says under its title.
const BODY: &str = "Each lane gets its own git worktree and branch off this pane\u{2019}s repo.";
/// The Agent field's ⓘ.
const AGENT_TIP: &str = "Claude lanes get the task typed in once Pulse reports them ready. Codex \
    lanes do not get it (no Pulse for Codex yet). Run on open runs your Run on open command from \
    Settings, without the task.";

/// A lane's task waiting for its Claude to come up. Kept nowhere else: a lane's task is not a
/// task record, so one that is never handed over is gone.
pub(super) struct Brief {
    pane: PaneId,
    branch: String,
    pub(super) line: String,
    /// The toast once it went.
    done: String,
    since: u64,
    /// The pane sat at its prompt on the previous look: the task goes out on the look after, so
    /// the agent's input has a moment to come up behind its own report.
    seen_ready: bool,
}

/// The dialog's fields: the task, the count (−/+), the agent, the preview, the refusal.
struct LaneForm {
    task: Entity<TextField>,
    count: usize,
    agent: Entity<Select>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl LaneForm {
    fn new(cx: &mut Context<Self>) -> Self {
        let opts = TextFieldOptions {
            placeholder: "what the agents should work on (e.g. fix the auth tests)".into(),
            ..TextFieldOptions::default()
        };
        let task = cx.new(|cx| TextField::new(opts, cx));
        let labels = LANE_AGENT_CHOICES.iter().map(|(_, label)| SharedString::from(*label));
        let agent = cx.new(|cx| Select::new(Size::Regular, labels.collect(), 0, cx));
        // Typing takes a stale "Describe the task" away; Enter does not (it is what showed it).
        let subscriptions = vec![
            cx.subscribe(&task, |form: &mut Self, _, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    form.error = None;
                    cx.notify();
                }
            }),
            cx.subscribe(&agent, |_, _, _: &SelectEvent, cx| cx.notify()),
        ];
        LaneForm { task, count: 2, agent, error: None, _subscriptions: subscriptions }
    }

    fn plan(&self, cx: &App) -> LaunchPlan {
        let choice = LANE_AGENT_CHOICES[self.agent.read(cx).selected()].0;
        plan_for(&self.task.read(cx).text(cx), self.count, choice)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.count = self.count.saturating_add_signed(delta).clamp(1, MAX_LANES);
        cx.notify();
    }

    /// A labelled field (`.st-fld`): the small label over its control.
    fn field(label: impl IntoElement, control: impl IntoElement) -> Div {
        div().flex().flex_col().gap(px(5.0)).child(label).child(control)
    }
}

impl Render for LaneForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let plan = self.plan(cx);
        // The one line under the fields, once there is a task: what Launch is about to open.
        let preview = if plan.task.is_empty() { String::new() } else { preview_line(&plan) };
        let label = |text: &'static str| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim)).child(text)
        };
        let button = |id: &'static str, glyph: &'static str, delta: isize| -> AnyElement {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(28.0))
                .cursor_pointer()
                .text_size(px(15.0))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
                .on_click(cx.listener(move |form, _: &ClickEvent, _, cx| form.step(delta, cx)))
                .child(glyph)
                .into_any_element()
        };
        // Settings' stepper: −, the count, +, one box.
        let stepper = div()
            .flex()
            .h(px(tokens::CTL_H_SM))
            .w(px(28.0 + 46.0 + 28.0 + 2.0))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(t.border_active))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS_SM))
            .overflow_hidden()
            .child(button("lanes-fewer", "\u{2212}", -1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(46.0))
                    .border_l_1()
                    .border_r_1()
                    .border_color(hsla(t.border_active))
                    .text_size(px(tokens::CTL_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(self.count.to_string()),
            )
            .child(button("lanes-more", "+", 1));
        let agent_label = div()
            .flex()
            .items_center()
            .child(label("Agent"))
            .child(info_tip("lane-tip", AGENT_TIP));
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(Self::field(label("Task"), self.task.clone()))
            .child(Self::field(label("Lanes"), stepper))
            .child(Self::field(agent_label, self.agent.clone()))
            .child(
                div()
                    .min_h(px(tokens::UI_FONT_XS * tokens::LINE_HEIGHT))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(preview),
            )
            .children(self.error.clone().map(|error| {
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.danger)).child(error)
            }))
    }
}

impl Workspace {
    /// The dialog on the active pane's folder without the git menu, for screenshots of it
    /// (`--actions workspace::OpenLaneDialog`). Debug builds only.
    #[cfg(debug_assertions)]
    pub(super) fn open_lane_dialog_here(
        &mut self,
        _: &super::OpenLaneDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&self.active) else { return };
        let root = pane.cwd.to_string_lossy().into_owned();
        self.open_lane_dialog(root, window, cx);
    }

    /// The launch dialog (`laneLaunchDialog`) on the repository at `root`. Launch refuses an
    /// empty task; Esc, the ✕ and Cancel make nothing.
    pub(super) fn open_lane_dialog(
        &mut self,
        root: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = cx.new(LaneForm::new);
        let check = form.clone();
        let mut launch = Choice::new("Launch", ChoiceKind::Primary, true);
        launch.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
            if !check.read(cx).plan(cx).task.is_empty() {
                return true;
            }
            let field = check.read(cx).task.clone();
            check.update(cx, |form, cx| {
                form.error = Some("Describe the task".into());
                cx.notify();
            });
            window.focus(&field.focus_handle(cx), cx);
            false
        }));
        let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
        let mut opts = DialogOptions::new("Launch agent lanes", vec![cancel, launch]);
        opts.body = Some(BODY.into());
        opts.content = Some(form.clone().into());
        opts.close_button = true;
        opts.focus = 1;
        opts.focus_view = Some(form.read(cx).task.focus_handle(cx));
        let this = cx.entity().downgrade();
        open_dialog(window, cx, opts, move |launch, window, cx| {
            if !launch {
                return;
            }
            let plan = form.read(cx).plan(cx);
            let _ = this.update(cx, |ws, cx| ws.launch_lanes(root, plan, window, cx));
        });
    }

    /// One worktree per lane, one after the other in the background (each takes the repository's
    /// index lock), then the lanes that worked open. A failed lane takes no sibling with it.
    fn launch_lanes(
        &mut self,
        root: String,
        plan: LaunchPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted = plan.clone();
        self.in_background(
            window,
            cx,
            move |git| {
                add_lane_worktrees(&wanted, |branch| {
                    git.add_worktree(&root, branch).map(|new| new.path)
                })
            },
            move |ws, (made, failed), window, cx| ws.open_lanes(&plan, &made, &failed, window, cx),
        );
    }

    /// The made lanes as a grid in a new tab, titled with the task and how many lanes it got (two
    /// launches of the same task are told apart); the Claude lanes' task armed; one toast says how
    /// it went (`handleLaunchLanes`).
    fn open_lanes(
        &mut self,
        plan: &LaunchPlan,
        made: &[MadeLane],
        failed: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for lane in made {
            self.forget_kept(&lane.path);
        }
        if made.is_empty() {
            let why = failed.first().map_or("unknown error", String::as_str);
            toast_refused(window, cx, format!("No lane could start \u{b7} {why}"));
            return;
        }
        // The grid of the lanes that exist, not of the planned ones: one pane per cell.
        let grid = lane_grid(made.len());
        let task = if plan.task.is_empty() { "Lanes" } else { plan.task.as_str() };
        let title = format!("{task} \u{b7} {}", made.len());
        let before = self.tabs.active_index();
        let mut cells = lane_cells(made);
        // Each lane runs under the default Claude account, as any new pane does.
        if let Some(account) = self.launcher.fresh().account {
            for cell in cells.iter_mut().flatten() {
                cell.insert("accountId".into(), account.clone().into());
            }
        }
        // The lanes' agents, picked here: they run (#500).
        let agents = cells.iter().flatten().filter_map(|c| c.get("startCommand")?.as_str());
        self.confirm_commands(agents, cx);
        let Some(ids) = self.tabs.open_grid_tab(&title, grid.rows, grid.cols, &cells) else {
            return;
        };
        let ids = self.start_tab(ids, None, before, window, cx);
        let started: Vec<(PaneId, &MadeLane)> = ids.into_iter().zip(made).collect();
        let note = self.arm_lane_tasks(&plan.task, &started, window, cx);
        let said = lanes_ready_toast(plan.branches.len(), made.len(), failed, note);
        if failed.is_empty() {
            toast(window, cx, said);
        } else {
            toast_refused(window, cx, said);
        }
    }

    /// Arms the task for the Claude lanes (`armLaneTasks`): typed once each reports ready, never
    /// on a command line. With Pulse off nothing can say an agent is up, so nothing is armed and
    /// the note for the launch toast says so. Codex and Run-on-open lanes get none.
    fn arm_lane_tasks(
        &mut self,
        task: &str,
        lanes: &[(PaneId, &MadeLane)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&'static str> {
        let claude: Vec<&(PaneId, &MadeLane)> =
            lanes.iter().filter(|(_, lane)| lane.agent.gets_task()).collect();
        let line = agent_line(task)?;
        if claude.is_empty() {
            return None;
        }
        if !crate::pulse::enabled(cx) {
            return Some(PULSE_OFF);
        }
        for (pane, lane) in claude {
            let branch = lane.branch.clone();
            let done = format!("Prompt of \u{201c}{branch}\u{201d} handed to its agent");
            self.arm_brief(*pane, branch, line.clone(), done, window, cx);
        }
        None
    }

    /// `line` for `pane`'s agent, typed in once it sits at its own prompt. `name` says whose in
    /// the toasts of what goes wrong; `done` is the toast when it went.
    pub(super) fn arm_brief(
        &mut self,
        pane: PaneId,
        name: String,
        line: String,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idle = self.briefs.is_empty();
        let brief = Brief { pane, branch: name, line, done, since: mono_ms(), seen_ready: false };
        self.briefs.push(brief);
        if idle {
            self.look_at_briefs(window, cx);
        }
    }

    /// Whether pane `pane`'s brief is still to be typed into it once its agent is ready.
    pub(super) fn brief_pending(&self, pane: PaneId) -> bool {
        self.briefs.iter().any(|b| b.pane == pane)
    }

    /// Looks at the waiting lane tasks every [`BRIEF_TICK`] until none waits.
    fn look_at_briefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(BRIEF_TICK).await;
                match this.update_in(cx, |ws, window, cx| ws.look_briefs(window, cx)) {
                    Ok(true) => {}
                    // No window for a moment (see `start_wait_sweep`): the next tick looks.
                    Err(_) if this.upgrade().is_some() => {}
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// One look (`TaskBriefs.look`): a lane whose agent sat at its own prompt on two looks in a
    /// row gets its task; one that waited too long is given up, and said so. A lane whose pane
    /// closed has nobody left to take it. Whether any still waits.
    fn look_briefs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = mono_ms();
        let mut due = Vec::new();
        for mut brief in std::mem::take(&mut self.briefs) {
            if !self.panes.contains_key(&brief.pane) {
                continue;
            }
            if now.saturating_sub(brief.since) >= BRIEF_WAIT_MS {
                let branch = &brief.branch;
                let text = format!(
                    "No Claude prompt seen in \u{201c}{branch}\u{201d}, so its task was not sent."
                );
                self.notice("Task", text, cx);
                continue;
            }
            let pulse = self.pulse_of(brief.pane, cx);
            let ready = pulse.as_ref().is_some_and(|p| p.key == Some(Key::Ready))
                && self.at_claudes_prompt(brief.pane, cx);
            if ready && brief.seen_ready {
                due.push(brief);
            } else {
                brief.seen_ready = ready;
                self.briefs.push(brief);
            }
        }
        for brief in due {
            self.hand_over(brief, window, cx);
        }
        !self.briefs.is_empty()
    }

    /// Whether `pane`'s Claude sits at its prompt (Pulse) and the screen shows its composer: a
    /// Pulse line alone is output any program can print (#510).
    fn at_claudes_prompt(&self, pane: PaneId, cx: &App) -> bool {
        agent_route(self.pulse_of(pane, cx).as_ref()) == Some(Route::Type)
            && self.panes.get(&pane).is_some_and(|p| p.view.read(cx).shows_claude_composer())
    }

    /// Types the task into the lane's agent, and Enter on its own a moment later, only if that
    /// agent still sits at its prompt then (`sendToAgent`): one large write would be read as a
    /// paste, and an Enter must never answer a question that came up in between.
    fn hand_over(&mut self, brief: Brief, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(&brief.pane) else { return };
        pane.view.read(cx).type_text(&brief.line);
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                let at_prompt = ws.at_claudes_prompt(brief.pane, cx);
                let branch = &brief.branch;
                match ws.panes.get(&brief.pane).filter(|_| at_prompt) {
                    Some(pane) => {
                        pane.view.read(cx).type_text("\r");
                        toast(window, cx, brief.done.clone());
                    }
                    // Long after the launch, with no click before it: it stays (#394).
                    None => ws.notice(
                        "Task",
                        format!(
                            "The prompt of \u{201c}{branch}\u{201d} was not sent: The agent moved \
                             on before the line could be submitted. The text is in its input."
                        ),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_pulse::{PulseInfo, Status};

    /// #510: a lane's task (and a hand-off's brief: the same wait) is typed only once the screen
    /// shows Claude's composer too: a shell that printed Pulse's "ready" gets nothing typed.
    #[gpui::test]
    fn a_lanes_task_waits_for_claudes_composer(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        // Even a terminal that runs nothing has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                manifold_core::palette::ThemeId::default(),
            ));
            view.update(cx, |ws, cx| {
                let launch = manifold_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
            })
        });
        // Its shell's end marks it exited (#419): before the status below, not over it.
        super::super::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let ready =
                    PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..Default::default() };
                ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(ready, cx));
                let (line, done) = ("fix it".to_owned(), "Sent".to_owned());
                let branch = "mani/fix-it".to_owned();
                let since = mono_ms();
                ws.briefs.push(Brief { pane: 1, branch, line, done, since, seen_ready: false });
            })
        });
        let look = |screen: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let shown = format!("\x1b[2J\x1b[H{screen}");
                    ws.panes[&1].view.read(cx).feed_output(shown.as_bytes());
                    // Ready on two looks in a row: the task goes.
                    ws.look_briefs(window, cx);
                    ws.look_briefs(window, cx);
                })
            });
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(SUBMIT_GAP_MS));
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent())
        };
        assert_eq!(look("user@box:~$ ", cx), "", "typed into a shell");
        cx.update(|_, cx| assert_eq!(view.read(cx).briefs.len(), 1, "the task still waits"));
        let rule = "─".repeat(30);
        let claude = format!("\u{25cf} ok\r\n\r\n{rule}\r\n\u{276f} \r\n{rule}");
        assert_eq!(look(&claude, cx), "fix it\r");
        cx.update(|_, cx| assert!(view.read(cx).briefs.is_empty()));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }
}
