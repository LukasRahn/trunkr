//! The context readout of a pane (Electron #1227): how full the context
//! window of its Claude session is, `Ctx 232.3K` in the agent's box of its header, the rest in its
//! tooltip. This is only the wiring (Electron's `renderer/pane-context.ts`): when to read and what
//! may be shown is `manifold_pulse::context::ContextSchedule`, the reading itself its
//! `ContextReader`, which runs off the UI thread.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui::{AnyElement, App, Context, Global, prelude::*, px};
use manifold_core::agent_tools::title_pane_name;
use manifold_core::chrome::ChromeTheme;
use manifold_core::claude_models::label_for_model;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::layout::PaneId;
use manifold_pulse::context::{ContextReader, ContextReading, ContextStep, context_readout};
use manifold_pulse::usage::usage_roots;
use manifold_pulse::{Agent, PulseInfo};
use manifold_ui::{Tip, hsla};

use super::Workspace;
use super::agent::readout_colour;
use super::card::header_part;

/// The one reader of the app: it remembers where each session's transcript is, for every pane of
/// every window.
struct Transcripts(Arc<ContextReader>);

impl Global for Transcripts {}

/// The folders a session transcript can be under: Claude Code's own and every account folder,
/// exactly the ones the 30-day total walks (`usage_roots`), asked again at every scan.
fn transcript_roots() -> Vec<PathBuf> {
    let (Some(home), Some(claude)) =
        (manifold_config::paths::manifold_home(), crate::pulse::claude_dir())
    else {
        return Vec::new();
    };
    usage_roots(claude, &home.join("claude-profiles")).into_iter().map(|(_, root)| root).collect()
}

fn reader(cx: &mut App) -> Arc<ContextReader> {
    if let Some(t) = cx.try_global::<Transcripts>() {
        return t.0.clone();
    }
    let reader = Arc::new(ContextReader::new(transcript_roots));
    cx.set_global(Transcripts(reader.clone()));
    reader
}

/// What of a pane's status the schedule gets: nothing on an SSH pane (its transcript is on the far
/// side; this also takes down a readout that showed before the pane went to SSH), nothing from
/// another agent than Claude (#283: no Claude transcript, and it takes down Claude's readout),
/// else the status.
fn schedule_input(local: bool, info: &PulseInfo) -> Option<&PulseInfo> {
    (local && info.agent == Agent::Claude).then_some(info)
}

impl Workspace {
    /// Pane `pane`'s agent reported `info`: the schedule takes it in, and reads if it says so.
    pub(super) fn context_status(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane) else { return };
        let input = schedule_input(p.launch.ssh.is_none(), info);
        let step = p.agent.context.on_status(input, Instant::now());
        self.context_step(pane, step, cx);
    }

    fn context_step(&mut self, pane: PaneId, step: ContextStep, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        // Only on a change: a status arrives with every tool call of the agent.
        if p.agent.context.reading != step.state.reading {
            cx.notify();
        }
        // Claude Code names its model at a session's start only: a pane that attached to a kept
        // terminal has it from the transcript (#1185).
        if p.agent.model.is_none() {
            let read = step.state.reading.as_ref().and_then(|r| r.model.as_deref());
            p.agent.model = read.and_then(label_for_model);
        }
        p.agent.context = step.state;
        if let Some(sid) = step.read {
            self.read_context(pane, sid, cx);
        }
    }

    /// One read, off the UI thread. Its answer goes back through the schedule with the id it was
    /// ASKED for, and always goes back (also empty), or the pane's one read in the air would be its
    /// last. A pane that restarted meanwhile (an account or target switch) is another pane with
    /// its own schedule: the answer is dropped.
    fn read_context(&mut self, pane: PaneId, sid: String, cx: &mut Context<Self>) {
        let Some(started) = self.panes.get(&pane).map(|p| p.started) else { return };
        let reader = reader(cx);
        cx.spawn(async move |this, cx| {
            let asked = sid.clone();
            // The title after the read: the read finds the transcript.
            let read = async move { (reader.read(&asked), reader.title(&asked)) };
            let (reading, title): (Option<ContextReading>, Option<String>) =
                cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |ws, cx| {
                let Some(p) = ws.panes.get(&pane).filter(|p| p.started == started) else { return };
                let step = p.agent.context.on_answer(&sid, reading, Instant::now());
                // Only the title of the session the pane is still on.
                let current = step.state.sid.as_deref() == Some(sid.as_str());
                ws.context_step(pane, step, cx);
                if let Some(title) = title.filter(|_| current) {
                    ws.name_from_title(pane, &sid, &title, cx);
                }
            });
        })
        .detach();
    }

    /// Pane `pane` is named after the title of its session `sid` (#553), as Claude Code wrote it:
    /// by default, with no call of its agent's. Never over a name the user typed, nor over one its
    /// agent gave it with `name_pane` (unless that was in an earlier session, whose task is
    /// over), and never a name another pane has.
    // shortcut: the title is whatever the transcript's last `ai-title` line says, and any program
    // of the user's can write that file, so one pane's agent could rename another title-named
    // pane (never a user-named one). Bind it to the pane once agents are seen doing that.
    pub(super) fn name_from_title(
        &mut self,
        pane: PaneId,
        sid: &str,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = title_pane_name(title) else { return };
        let earlier = self.tabs.named_in(pane).is_some_and(|s| s != sid);
        let agents = self.tabs.named_by(pane) == Some("agent") && !earlier;
        if agents || self.tabs.user_named(pane) || self.name_taken(pane, &name) {
            return;
        }
        if self.tabs.rename_by(pane, &name, "title", None) {
            cx.notify();
        }
    }

    /// The readout in the agent's box, while the pane has a reading for its session: plain faint
    /// text like the plan readout, tinted near the limit of a proven window.
    pub(super) fn render_context(
        &self,
        pane: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
    ) -> Option<AnyElement> {
        let p = self.panes.get(&pane)?;
        let reading = p.agent.context.reading.as_ref().filter(|_| p.launch.ssh.is_none())?;
        let r = context_readout(reading);
        let text = gpui::div()
            .text_size(px(frame.status_font))
            .text_color(hsla(readout_colour(r.level, t)))
            .child(r.text);
        Some(header_part(frame).child(Tip::new(("context-tip", pane), r.title, text)).into_any())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_pulse::Status;

    fn status() -> PulseInfo {
        PulseInfo { status: Status::Done, sid: Some("a".into()), ..PulseInfo::default() }
    }

    #[test]
    fn the_schedule_hears_a_status_only_from_a_local_claude_pane() {
        let info = status();
        assert_eq!(schedule_input(true, &info), Some(&info));
        assert_eq!(schedule_input(false, &info), None);
        for agent in [Agent::Codex, Agent::OpenCode] {
            let other = PulseInfo { agent, ..status() };
            assert_eq!(schedule_input(true, &other), None, "{agent:?}: no Claude transcript");
        }
    }

    /// A local Claude pane's status reaches the schedule, which reads its session's transcript:
    /// the readout shows, and the session's title names the pane (#553), only while the pane is
    /// still on that session.
    #[gpui::test]
    fn a_status_reads_its_transcript_and_the_title_names_the_pane(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("projects").join("p");
        std::fs::create_dir_all(&project).unwrap();
        let usage =
            r#"{"input_tokens":1000,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}"#;
        let lines = [
            format!(
                r#"{{"type":"assistant","message":{{"model":"claude-opus-5-5","usage":{usage}}}}}"#
            ),
            r#"{"type":"ai-title","aiTitle":"Fix the login"}"#.to_owned(),
        ];
        std::fs::write(project.join("a.jsonl"), lines.join("\n")).unwrap();
        let roots = root.path().to_path_buf();
        let reader = ContextReader::new(move || vec![roots.clone()]);
        cx.update(|_, cx| cx.set_global(Transcripts(Arc::new(reader))));
        // A local pane, its terminal idle: it has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let launch = manifold_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
            })
        });
        let report = |sid: &str, cx: &mut gpui::VisualTestContext| {
            let info = PulseInfo { sid: Some(sid.into()), ..status() };
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
        };
        let named = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).pane_label(1).to_string())
        };
        // A read that lands once the pane is on another session names nothing: "a"'s title
        // comes after the pane went on to "b", which has no transcript.
        report("a", cx);
        report("b", cx);
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let landed = cx.update(|_, cx| view.read(cx).panes[&1].agent.context.flight.is_none());
        assert!(landed, "a read is still in the air");
        assert_ne!(named(cx), "Fix the login", "a session the pane left named it");
        report("a", cx);
        let read = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&1].agent.context.reading.clone())
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while read(cx).is_none() {
            assert!(Instant::now() < deadline, "the transcript was never read");
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert_eq!(read(cx).map(|r| r.tokens), Some(1000));
        assert_eq!(named(cx), "Fix the login");
        // Acceptance (#1185): the model chip of a pane no session start was seen of.
        let model = cx.update(|_, cx| view.read(cx).panes[&1].agent.model.clone());
        assert_eq!(model, label_for_model("claude-opus-5-5"));
        assert!(model.is_some());
    }
}
