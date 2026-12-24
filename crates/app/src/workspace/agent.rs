//! The agent's box in a pane header (Electron's `.pane-agent` in `pane-header.ts`, and the model
//! and queue parts of `terminal-pane.ts`): the plan readout, the context readout (`context`), the
//! account tag, the model chip and the queue tag, shown right to left, so as the header narrows
//! the readouts go first and the queue last. Then the model menu (`/model` typed into the pane), the queue menu, and "Queue a
//! follow-up…" in the header menu's Session section. A queued prompt is delivered by the Pulse
//! hook at the agent's Stop, never typed into the pty (`manifold_pulse::queue`). An agent other
//! than Claude Code (#283) gets its name instead of those, which are Claude Code's alone.

use gpui::{
    AnyElement, Context, Div, MouseButton, MouseDownEvent, Pixels, Point, Window, div, prelude::*,
    px,
};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::claude_models::{
    MODEL_CHOICES, READOUT_CRITICAL, READOUT_WARN, ReadoutLevel, label_for_model, plan_readout,
};
use manifold_core::clock::epoch_now_ms;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::layout::{self, PaneId};
use manifold_pulse::agent_session::next_agent_session;
use manifold_pulse::context::ContextSchedule;
use manifold_pulse::usage::plan::{PLAN_FRESH_MS, plan_reading_fresh};
use manifold_pulse::{Agent, PulseInfo, Status, queue};
use manifold_ui::{MenuFamily, MenuItem, Tip, hsla, open_dropdown, toast_refused, toast_result};

use super::Workspace;
use super::card::{header_group, header_part};
use crate::icons::{self, icon};

/// How readily the agent's box gives way (`.pane-agent`): after the folder, before the hints.
const AGENT_GIVES_WAY: f32 = 1e24;
/// A queued prompt in the queue menu: its first line, cut beyond this.
const QUEUE_ITEM_CHARS: usize = 60;
/// A queued prompt's tooltip shows this much of it.
const QUEUE_TIP_CHARS: usize = 600;

/// What the header keeps of a pane's agent beside its status.
#[derive(Default)]
pub(super) struct PaneAgent {
    /// The model's label (`currentModel`): from the status that reported one, or from a switch
    /// here. Latched: it may go stale when the user types `/model` in the pane.
    pub(super) model: Option<String>,
    /// Its queued prompts, as last read.
    queued: Vec<queue::Entry>,
    /// The reads of the queue started so far: only the latest one's answer is taken, so a read
    /// from before a removal cannot bring the removed prompt back.
    queue_reads: u64,
    /// When its session's context fill is read, and the reading its header shows.
    pub(super) context: ContextSchedule,
    /// The Claude Code session the session snapshot records for it, for a resume at the next
    /// start: it follows whether the agent is still in the pane.
    pub(super) remembered: Option<String>,
}

impl PaneAgent {
    /// A pane whose start resumed `session`: it remembers that one from the start, since no status
    /// reaches it before the user's first prompt, and a quit before that must still find it.
    pub(super) fn resuming(session: Option<String>) -> PaneAgent {
        PaneAgent { remembered: session, ..PaneAgent::default() }
    }
}

/// A readout's colour (`--usage-color`): faint, or the tint near a limit. One for both readouts,
/// so the plan and the context readout read alike.
pub(super) fn readout_colour(level: ReadoutLevel, t: &ChromeTheme) -> Rgba {
    match level {
        ReadoutLevel::Normal => t.text_faint,
        ReadoutLevel::Warn => Rgba::hex(READOUT_WARN),
        ReadoutLevel::Critical => Rgba::hex(READOUT_CRITICAL),
    }
}

/// A tag that opens a menu (`.pane-tag`): the header's height less 12 px, the hover fill, its text
/// in `hover` under the mouse. A press opens its list under it (#674) and never starts a header
/// drag.
pub(super) fn menu_tag(
    id: (&'static str, PaneId),
    colour: Rgba,
    hover: Rgba,
    frame: &FrameMetrics,
    t: &ChromeTheme,
    cx: &mut Context<Workspace>,
    open: fn(&mut Workspace, PaneId, Point<Pixels>, &mut Window, &mut Context<Workspace>),
) -> gpui::Stateful<Div> {
    let (name, pane) = id;
    let fill = t.bg_active;
    div()
        .id(id)
        .debug_selector(move || format!("{name}-tag-{pane}"))
        .relative()
        .child(manifold_ui::menu_anchor(manifold_ui::Align::Left))
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(frame.header_h - 12.0))
        .px(px(6.0))
        .rounded(manifold_ui::rpx(5.0))
        .bg(hsla(t.hover))
        .hover(move |s| s.bg(hsla(fill)).text_color(hsla(hover)))
        .text_size(px(frame.status_font))
        .text_color(hsla(colour))
        .whitespace_nowrap()
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                ws.press_tag(pane, event.position, open, window, cx);
            }),
        )
}

impl Workspace {
    /// A header tag's press: its pane becomes the active one, except out in its own window, where
    /// the main window stays as it was (#608), and the tag's list opens.
    pub(super) fn press_tag(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        open: fn(&mut Workspace, PaneId, Point<Pixels>, &mut Window, &mut Context<Workspace>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_unless_detached(pane, window, cx);
        open(self, pane, at, window, cx);
    }

    /// The agent's box: `[plan] [context] [account ▾] [model ▾] [≡ n] [connection ▾]`, each part
    /// only while it has something to show; nothing at all when none has. Another agent than
    /// Claude: its name.
    pub(super) fn render_agent(
        &self,
        pane: PaneId,
        info: Option<&PulseInfo>,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = self.panes.get(&pane)?;
        // Right to left (row-reverse): the box wraps its last parts away first, so where the pane
        // runs goes last of all.
        let mut parts: Vec<AnyElement> = Vec::new();
        parts.extend(self.render_connection_chip(pane, frame, t, cx));
        if let Some(agent) = info.map(|i| i.agent).filter(|&a| a != Agent::Claude) {
            let tip = match agent {
                Agent::Codex => "Codex, read from its window title: working or ready only",
                Agent::Program => "A program, reporting its status itself (OSC 7501)",
                _ => "OpenCode, reported by Manifold\u{2019}s plugin",
            };
            let name = header_part(frame)
                .text_size(px(frame.status_font))
                .text_color(hsla(t.text_dim))
                .child(agent.label());
            parts.push(Tip::new(("agent-tip", pane), tip, name).into_any_element());
        }
        if !p.agent.queued.is_empty() {
            let n = p.agent.queued.len();
            let tip = if n == 1 {
                "1 queued prompt. Runs when this agent finishes".to_owned()
            } else {
                format!("{n} queued prompts. Run one after another as this agent finishes")
            };
            let accent = t.accent;
            let tag =
                menu_tag(("queue", pane), accent, accent, frame, t, cx, Self::open_queue_menu)
                    .child(icon(icons::QUEUE, 12.0).text_color(hsla(accent)))
                    .child(n.to_string());
            let tag = Tip::new(("queue-tip", pane), tip, tag);
            parts.push(header_part(frame).child(tag).into_any());
        }
        // While a live Claude session is in the pane: a status of Claude's that is not the shell's
        // exit. Not on an SSH pane, where a pick could not be typed.
        let claude = info.is_some_and(|i| i.agent == Agent::Claude && i.status != Status::Exited);
        if p.launch.ssh.is_none() && claude {
            let label = p.agent.model.as_deref().unwrap_or("Model");
            let tip = "Claude model. A switch sets the default for new sessions too";
            let (dim, lit) = (t.text_dim, t.text);
            let tag = menu_tag(("model", pane), dim, lit, frame, t, cx, Self::open_model_menu)
                .child(format!("{label} \u{25be}"));
            let tag = Tip::new(("model-tip", pane), tip, tag);
            parts.push(header_part(frame).child(tag).into_any());
        }
        parts.extend(self.render_account_chip(pane, frame, t, cx));
        parts.extend(self.render_context(pane, frame, t));
        let status_at = p.view.read(cx).status_at();
        if let Some((text, level)) = info.and_then(|i| header_plan(i, status_at, epoch_now_ms())) {
            let readout = header_part(frame)
                .text_size(px(frame.status_font))
                .text_color(hsla(readout_colour(level, t)))
                .child(text);
            parts.push(readout.into_any());
        }
        if parts.is_empty() {
            return None;
        }
        let group = header_group(AGENT_GIVES_WAY, frame).flex_row_reverse().children(parts);
        Some(group.into_any_element())
    }

    /// Draws the headers again when a pane's plan readout went stale after `since` (the wait
    /// sweep's last round) and by `now`: nothing else draws an idle window.
    pub(super) fn expire_plans(&self, since: u64, now: u64, cx: &mut Context<Self>) {
        let stale = self.panes.values().any(|p| {
            let view = p.view.read(cx);
            view.pulse().is_some_and(|i| i.wk.is_some() || i.s5.is_some())
                && plan_went_stale(view.status_at(), since, now)
        });
        if stale {
            cx.notify();
        }
    }

    /// A status for `pane`'s agent: the model it reported, its queue read again (the hook takes
    /// one at each Stop), and its context fill when the schedule says so.
    pub(super) fn agent_status(&mut self, pane: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if let Some(label) = info.model.as_deref().and_then(label_for_model) {
            p.agent.model = Some(label);
        }
        // Not once the quit is decided: the shells end then, and what each pane remembers now is
        // what the last snapshot must record.
        if !self.quit.under_way {
            let ssh = p.launch.ssh.is_some();
            p.agent.remembered = next_agent_session(p.agent.remembered.as_deref(), Some(info), ssh);
        }
        self.refresh_queue(pane, cx);
        self.context_status(pane, info, cx);
    }

    /// Reads `pane`'s queue again, off the UI thread, and repaints its tag when it changed.
    pub(super) fn refresh_queue(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(root) = self.launcher.queue_root() else { return };
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.agent.queue_reads += 1;
        let read_no = p.agent.queue_reads;
        cx.spawn(async move |this, cx| {
            let read = async move { queue::list(&root, &layout::leaf_id(pane)) };
            let queued = cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |ws, cx| {
                let Some(p) = ws.panes.get_mut(&pane) else { return };
                if p.agent.queue_reads == read_no && p.agent.queued != queued {
                    p.agent.queued = queued;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The model chip's menu (`showModelMenu`): every choice, the pane's own marked. Not on an
    /// SSH pane (it has no chip): this app never types into one on its own.
    fn open_model_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane) else { return };
        if p.launch.ssh.is_some() {
            return;
        }
        let this = cx.entity().downgrade();
        let mut items: Vec<MenuItem> = MODEL_CHOICES
            .iter()
            .map(|&choice| {
                let this = this.clone();
                let pick = move |window: &mut Window, cx: &mut gpui::App| {
                    let alias = choice.alias;
                    let _ = this.update(cx, |ws, cx| ws.switch_model(pane, alias, window, cx));
                };
                let current = p.agent.model.as_deref() == Some(choice.label);
                MenuItem::item(choice.label, pick).current(current)
            })
            .collect();
        items.push(MenuItem::Separator);
        items.push(MenuItem::Note("Sets the default for new sessions".into()));
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// `switchModel`: typed into the pane, the chip shows the pick at once, the pane gets the
    /// keyboard back (out in its own window, the main window stays as it was, #610). When the
    /// pane's screen makes typing unsafe (#286), a toast says so instead.
    pub(super) fn switch_model(
        &mut self,
        pane: PaneId,
        alias: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if p.view.read(cx).switch_model(alias) {
            let choice = MODEL_CHOICES.iter().find(|c| c.alias == alias);
            p.agent.model = choice.map(|c| c.label.to_owned());
        } else {
            toast_refused(window, cx, "Clear the prompt, then switch");
        }
        self.activate_unless_detached(pane, window, cx);
        cx.notify();
    }

    /// The queue tag's menu (`showQueueMenu`, #583), from the queue as it is now: each prompt with
    /// an × that removes it (hover shows it whole, a click on it does nothing), then Clear.
    fn open_queue_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.launcher.queue_root() else { return };
        let queued = queue::list(&root, &layout::leaf_id(pane));
        let Some(p) = self.panes.get_mut(&pane) else { return };
        // A read still on its way is older than this one.
        p.agent.queue_reads += 1;
        p.agent.queued = queued.clone();
        cx.notify();
        let head = match queued.len() {
            0 => "Nothing queued".to_owned(),
            n => format!("{n} queued"),
        };
        let mut items = vec![MenuItem::Head(head.into())];
        if !queued.is_empty() {
            items
                .extend([MenuItem::Note("Run when the agent is done".into()), MenuItem::Separator]);
        }
        let this = cx.entity().downgrade();
        for entry in &queued {
            let this = this.clone();
            let (root, name) = (root.clone(), entry.name.clone());
            let remove = move |_: &mut Window, cx: &mut gpui::App| {
                if let Err(e) = queue::remove(&root, &layout::leaf_id(pane), &name) {
                    log::warn!("queue: pane {pane}: {e}");
                }
                let _ = this.update(cx, |ws, cx| ws.refresh_queue(pane, cx));
            };
            // The whole prompt on hover, cut where a pasted wall would outgrow the window.
            let text: String = entry.text.chars().take(QUEUE_TIP_CHARS).collect();
            let text = if text.len() < entry.text.len() { format!("{text}\u{2026}") } else { text };
            let whole = match &entry.looping {
                Some(spec) => format!("{text}\nUntil: {}", spec.goal),
                None => text,
            };
            let item = MenuItem::item(queue_label(entry), |_, _| {}).inert().tip(whole);
            items.push(item.removable(remove));
        }
        if !queued.is_empty() {
            items.push(MenuItem::Separator);
            let clear = move |_: &mut Window, cx: &mut gpui::App| {
                queue::clear(&root, &layout::leaf_id(pane));
                let _ = this.update(cx, |ws, cx| ws.refresh_queue(pane, cx));
            };
            items.push(MenuItem::item("Clear the queue", clear).danger());
        }
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The Session section's "Queue a follow-up…": only for a live local session with Pulse on,
    /// the hook that delivers it runs inside the pane's own Claude (so not while another agent
    /// reports there).
    pub(super) fn queue_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        let p = self.panes.get(&pane)?;
        let view = p.view.read(cx);
        let live = view.exit_code().is_none();
        let other = view.pulse().is_some_and(|i| i.agent != Agent::Claude);
        if !live || other || p.launch.ssh.is_some() || !crate::pulse::enabled(cx) {
            return None;
        }
        self.launcher.queue_root()?;
        let this = cx.entity().downgrade();
        let ask = move |window: &mut Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |ws, cx| ws.ask_follow_up(pane, window, cx));
        };
        let tip = "Runs by itself when this pane\u{2019}s agent finishes its turn";
        Some(MenuItem::item("Queue a follow-up\u{2026}", ask).tip(tip))
    }

    /// `promptQueueAdd`: asks for the prompt, then queues it, or says why it did not.
    fn ask_follow_up(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.launcher.queue_root();
        let this = cx.entity().downgrade();
        let add = move |text: String,
                        spec: Option<queue::LoopSpec>,
                        window: &mut Window,
                        cx: &mut gpui::App| {
            let Some(root) = root else { return };
            let id = layout::leaf_id(pane);
            let added = match &spec {
                Some(spec) => queue::enqueue_loop(&root, &id, &text, spec),
                None => queue::enqueue(&root, &id, &text),
            };
            toast_result(window, cx, added.map(|_| "Queued"));
            let _ = this.update(cx, |ws, cx| ws.refresh_queue(pane, cx));
        };
        let on_queue = move |(text, spec), window: &mut Window, cx: &mut gpui::App| {
            add(text, spec, window, cx)
        };
        super::queue_form::ask(window, cx, on_queue);
    }

    /// A pane that closes for good never reaches another Stop: what it had queued goes with it.
    /// Not on a restart (an account or target switch), which keeps the pane and its follow-ups.
    pub(super) fn drop_queue(&self, pane: PaneId) {
        if let Some(root) = self.launcher.queue_root() {
            queue::clear(&root, &layout::leaf_id(pane));
        }
    }
}

/// The plan readout `info` carries while it is fresh (#419): the hook sends a reading under 15
/// minutes old, and it ages from its status on, as on the account cards.
fn header_plan(info: &PulseInfo, status_at: u64, now: u64) -> Option<(String, ReadoutLevel)> {
    if !plan_reading_fresh(status_at as f64, now as f64) {
        return None;
    }
    plan_readout(info.wk, info.s5)
}

/// Whether the readout of a status that came at `status_at` went stale after `since` and by
/// `now` ([`header_plan`]'s edge).
fn plan_went_stale(status_at: u64, since: u64, now: u64) -> bool {
    let end = status_at.saturating_add(PLAN_FRESH_MS as u64);
    since < end && end <= now
}

/// A queued prompt's row in the menu; a loop leads with how far it is.
fn queue_label(entry: &queue::Entry) -> String {
    let line = first_line(&entry.text);
    match &entry.looping {
        Some(spec) => format!("\u{21bb} {}/{} {line}", entry.rounds, spec.max),
        None => line,
    }
}

/// A queued prompt in the menu: its first line, cut with an ellipsis.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > QUEUE_ITEM_CHARS {
        let kept: String = line.chars().take(QUEUE_ITEM_CHARS - 3).collect();
        format!("{kept}\u{2026}")
    } else {
        line.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PLAN_FRESH_MS, PulseInfo, first_line, header_plan, plan_went_stale, queue, queue_label,
    };

    /// #419: the readout ages with the status it came on, and exactly one sweep round sees it go,
    /// so an idle header is drawn once for it.
    #[test]
    fn a_plan_readout_goes_stale_with_its_status() {
        let info = PulseInfo { wk: Some(40), s5: Some(98), ..PulseInfo::default() };
        let (at, fresh) = (1_790_000_000_000, PLAN_FRESH_MS as u64);
        assert_eq!(header_plan(&info, at, at + fresh - 1).unwrap().0, "Week 40% \u{b7} 5h 98%");
        assert!(header_plan(&info, at, at + fresh).is_none(), "hours later it says nothing");
        assert!(header_plan(&info, 0, at).is_none());
        let rounds =
            [(at, at + fresh - 1), (at + fresh - 1, at + fresh), (at + fresh, at + 2 * fresh)];
        assert_eq!(
            rounds.map(|(since, now)| plan_went_stale(at, since, now)),
            [false, true, false]
        );
    }

    #[test]
    fn a_loop_says_how_far_it_is_in_the_menu() {
        let looping = Some(queue::LoopSpec { goal: "green".into(), max: 5 });
        let name = String::new();
        let entry = queue::Entry { name, text: "retry\nmore".into(), looping, rounds: 2 };
        assert_eq!(queue_label(&entry), "\u{21bb} 2/5 retry");
        assert_eq!(queue_label(&queue::Entry { looping: None, ..entry }), "retry");
    }

    /// #286: a switch the pane's screen makes unsafe types nothing, says so and keeps the chip;
    /// a draft is stashed and the chip shows the pick at once.
    #[gpui::test]
    fn a_refused_model_switch_says_so_and_keeps_the_chip(cx: &mut gpui::TestAppContext) {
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
            });
        });
        let switch = |screen: String, alias, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let shown = format!("\x1b[2J\x1b[H{screen}");
                    ws.panes[&1].view.read(cx).feed_output(shown.as_bytes());
                    ws.switch_model(1, alias, window, cx);
                    (ws.panes[&1].agent.model.clone(), ws.overlay.read(cx).toast_showing())
                })
            })
        };
        let rule = "─".repeat(30);
        let composer = |note: &str| format!("\r\n{note:>30}\r\n{rule}\r\n❯ my draft\r\n{rule}");
        assert_eq!(switch(composer(""), "opus", cx), (Some("Opus".into()), false));
        let held = composer("› stashed");
        assert_eq!(switch(held, "haiku", cx), (Some("Opus".into()), true), "typed beside a stash");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    #[test]
    fn a_queued_prompt_shows_its_first_line_cut_to_the_menu() {
        assert_eq!(first_line("run the tests\nthen fix them"), "run the tests");
        assert_eq!(first_line(&"x".repeat(60)), "x".repeat(60));
        assert_eq!(first_line(&"é".repeat(61)), format!("{}\u{2026}", "é".repeat(57)));
        assert_eq!(first_line(""), "");
    }

    /// The session snapshot records the Claude session a local pane runs, for a resume at the
    /// next start; once the quit is decided no status changes it, so the last write before the
    /// shells end keeps it (Electron's freeze).
    #[gpui::test]
    fn the_snapshot_records_a_panes_session_until_the_quit(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let report = |sid: &str, cx: &mut gpui::VisualTestContext| {
            let info = PulseInfo {
                status: manifold_pulse::Status::Done,
                sid: Some(sid.into()),
                ..PulseInfo::default()
            };
            // Taken in within the update. Nothing runs the tasks: the idle terminal never started,
            // and its end, which ends the session too, may come at once (Linux).
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
        };
        let recorded = |sid: &str, cx: &mut gpui::VisualTestContext| {
            let snap = cx.update(|_, cx| view.read(cx).session_state().0);
            snap.to_string().contains(&format!("\"agentSession\":\"{sid}\""))
        };
        // A pane the start resumed remembers that session before any status.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let shell = crate::pane::Shell::idle().resumed(Some("resumed-session".into()));
                let launch = manifold_core::shell::PaneLaunch::default();
                ws.new_pane(1, shell, launch, window, cx);
            })
        });
        assert!(recorded("resumed-session", cx), "the resumed session was not remembered");
        report("first-session", cx);
        assert!(recorded("first-session", cx), "the snapshot did not record the session");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.quit.under_way = true));
        report("second-session", cx);
        assert!(recorded("first-session", cx), "a status after the quit changed it");
    }
}
