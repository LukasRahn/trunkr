//! A workflow of the agent's: one line with a stroke for each phase, and opened its phases as
//! branches of one stem, each with its agents and what they do now. An agent leads to its own
//! conversation as far as it is written.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use trunkr_chat::flow::{Flow, Step, StepState};
use trunkr_chat::history::Past;
use trunkr_chat::model::{Task, TaskStatus};
use trunkr_chat::rows::took_words;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{IconButton, IconKind, Tip, cut_text, flash_refused, hsla};

use super::entry::tokens_words;
use super::marks::THICK;
use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;

/// Where the stem stands, and how far a branch goes from it.
const STEM: f32 = 17.0;
const BRANCH: f32 = 10.0;
const ROW: f32 = 26.0;
/// The strokes of all phases together are at most this wide.
const STROKES: f32 = 132.0;

/// How a phase shows: how much of its stroke is filled, and in which colour.
fn stroke_of(flow: &Flow, phase: Option<usize>, t: &ChromeTheme) -> (f32, Rgba) {
    let n = flow.count(phase);
    let part = if n.all == 0 { 0.0 } else { (n.done + n.failed) as f32 / n.all as f32 };
    let colour = match (n.failed > 0, n.over()) {
        (true, _) => t.danger.visible_on(t.bg_elev),
        (_, true) => t.text,
        _ => t.accent,
    };
    (part, colour)
}

/// Its phases in order, then the agents of none.
fn phases(flow: &Flow) -> Vec<(Option<usize>, String)> {
    let named = flow.phases.iter().enumerate().map(|(i, name)| (Some(i), name.clone()));
    let rest = flow.of(None).next().is_some();
    named.chain(rest.then(|| (None, String::new()))).collect()
}

/// How long `step` took so far.
fn took(step: &Step, now: u64) -> Option<u64> {
    let runs = || step.started.filter(|_| step.state == StepState::Runs);
    step.ms.or_else(|| now.checked_sub(runs()?)).filter(|ms| *ms >= 1000)
}

impl ChatView {
    /// The workflows that run, over the message field.
    pub(super) fn render_flows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let runs = |task: &&Task| task.flow.is_some() && task.status.runs();
        let tasks = self.chat().tasks.iter().filter(runs);
        tasks
            .map(|task| {
                let open = self.flows_open.contains(&task.id);
                self.render_flow(task, open, None, t, cx)
            })
            .collect()
    }

    /// `entry`: its card in the conversation, which folds with that row.
    pub(super) fn render_flow(
        &self,
        task: &Task,
        open: bool,
        entry: Option<u64>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty = Flow::default();
        let flow = task.flow.as_ref().unwrap_or(&empty);
        let all = flow.all();
        let now = epoch_now_ms();
        let end = if task.status.runs() { Some(now) } else { task.ended };
        let time = end.zip(task.started).and_then(|(end, start)| end.checked_sub(start));
        let (id, stop) = (task.id.clone(), task.id.clone());
        let key = format!("{}-{}", if entry.is_some() { "card" } else { "dock" }, task.id);
        let named = |what: &str| gpui::SharedString::from(format!("flow-{what}-{key}"));
        let has = !flow.steps.is_empty() || !flow.phases.is_empty();
        let lines = phases(flow);
        let wide = (STROKES / lines.len().max(1) as f32 - 3.0).clamp(3.0, 22.0);
        let strokes = lines.iter().map(|(phase, _)| {
            let (part, colour) = stroke_of(flow, *phase, t);
            div()
                .flex_none()
                .w(px(wide))
                .h(px(THICK + 1.0))
                .rounded(trunkr_ui::rpx(1.0))
                .bg(hsla(t.track()))
                .child(
                    div().h_full().w(relative(part)).rounded(trunkr_ui::rpx(1.0)).bg(hsla(colour)),
                )
        });
        let result = task.result.as_deref().and_then(|r| r.lines().next()).unwrap_or_default();
        let result = Some(result.to_owned()).filter(|r| !task.status.runs() && !r.is_empty());
        let quiet = |d: gpui::Div| d.flex_none().text_size(px(tokens::UI_FONT_XS));
        let head = div()
            .id(named("head"))
            .debug_selector(|| "chat-flow".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(36.0))
            .pl(px(10.0))
            .pr(px(6.0))
            .when(has, |d| {
                d.cursor_pointer().hover(|s| s.bg(hsla(t.hover))).on_click(cx.listener(
                    move |this, _, _, cx| match entry {
                        Some(entry) => this.toggle(entry, cx),
                        None => {
                            if !this.flows_open.remove(&id) {
                                this.flows_open.insert(id.clone());
                            }
                            cx.notify();
                        }
                    },
                ))
            })
            .child(self.task_mark(task, t, cx))
            .child(
                cut_text(named("name"), task.title.clone())
                    .flex_1()
                    .min_w(px(40.0))
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(div().flex().flex_none().gap(px(3.0)).children(strokes))
            .when(all.all > 0, |d| {
                d.child(quiet(div()).text_color(hsla(t.text_dim)).child(format!(
                    "{}/{}",
                    all.done + all.failed,
                    all.all
                )))
            })
            .children(
                time.filter(|ms| *ms >= 1000)
                    .map(|ms| quiet(div()).text_color(hsla(t.text_faint)).child(took_words(ms))),
            )
            .children(task.tokens.filter(|n| *n > 0 && !task.status.runs()).map(|n| {
                quiet(div())
                    .text_color(hsla(t.text_faint))
                    .child(format!("{} tokens", tokens_words(n)))
            }))
            .when(task.status == TaskStatus::Running, |d| {
                d.child(Tip::new(
                    named("stop-tip"),
                    "Stop",
                    IconButton::svg(named("stop"), IconKind::Nav, icons::OFF).on_press(
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop_task(&stop, cx)
                        }),
                    ),
                ))
            })
            .when(has, |d| {
                let icon = if open { icons::CHEVRON } else { icons::RIGHT };
                d.child(icons::icon(icon, 12.0).flex_none().text_color(hsla(t.text_faint)))
            });
        let list = open && has;
        let card = super::tasks::panel("chat-flow-box", t)
            .child(head)
            .children(result.map(|result| {
                cut_text(named("result"), result)
                    .px(px(32.0))
                    .pb(px(tokens::SPACE_SM))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
            }))
            .when(list, |d| {
                let list = div()
                    .id(named("list"))
                    .pb(px(tokens::SPACE_SM))
                    .border_t_1()
                    .border_color(hsla(t.border))
                    .pt(px(tokens::SPACE_XS))
                    // In the conversation all of it shows: one list in another scrolls badly.
                    .when(entry.is_none(), |d| d.max_h(px(280.0)).overflow_y_scroll());
                d.child(list.children(self.flow_rows(task, flow, &lines, &key, now, t, cx)))
            });
        div().id(named("box")).w_full().flex_none().child(card).into_any_element()
    }

    /// The phases on their stem, each with its agents.
    #[expect(clippy::too_many_arguments, reason = "what the rows are drawn from")]
    fn flow_rows(
        &self,
        task: &Task,
        flow: &Flow,
        lines: &[(Option<usize>, String)],
        key: &str,
        now: u64,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // `stem`: how much of the row's height it goes down beside it.
        let row = |stem: f32, branch: f32| {
            div()
                .relative()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .h(px(ROW))
                .pl(px(STEM + branch + 6.0))
                .pr(px(10.0))
                .child(
                    div()
                        .absolute()
                        .left(px(STEM))
                        .top_0()
                        .w(px(1.0))
                        .h(relative(stem))
                        .bg(hsla(t.track())),
                )
        };
        let last_phase = lines.len().saturating_sub(1);
        let mut out = Vec::new();
        for (n, (phase, name)) in lines.iter().enumerate() {
            let count = flow.count(*phase);
            let (_, colour) = stroke_of(flow, *phase, t);
            let begun = count.done + count.failed + count.runs > 0;
            let label = if name.is_empty() { "Agents".to_owned() } else { name.clone() };
            out.push(
                row(if n == last_phase { 0.5 } else { 1.0 }, BRANCH)
                    .child(
                        div()
                            .absolute()
                            // From the stem's edge on: one over the other they would be darker.
                            .left(px(STEM + 1.0))
                            .top(px(ROW / 2.0 - THICK / 2.0))
                            .w(px(BRANCH - 1.0))
                            .h(px(THICK))
                            .bg(hsla(if begun { colour } else { t.track() })),
                    )
                    .child(
                        cut_text(gpui::SharedString::from(format!("phase-{key}-{n}")), label)
                            .flex_1()
                            .min_w(px(0.0))
                            .text_color(hsla(if begun { t.text } else { t.text_faint })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint))
                            .child(match (count.all, begun) {
                                (0, _) => "waits".to_owned(),
                                _ => format!("{}/{}", count.done + count.failed, count.all),
                            }),
                    )
                    .into_any_element(),
            );
            for (i, step) in flow.of(*phase) {
                // Under the last branch the stem has ended.
                let line = row(if n == last_phase { 0.0 } else { 1.0 }, BRANCH + 14.0);
                out.push(self.flow_step(task, i, step, line, key, now, t, cx));
            }
        }
        out
    }

    #[expect(clippy::too_many_arguments, reason = "one row of a list")]
    fn flow_step(
        &self,
        task: &Task,
        i: usize,
        step: &Step,
        line: gpui::Div,
        key: &str,
        now: u64,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let named = |what: &str| gpui::SharedString::from(format!("flow-{what}-{key}-{i}"));
        let mark = match step.state {
            StepState::Runs => {
                trunkr_ui::motion::spinner(named("spin"), 11.0, hsla(t.text_dim), cx)
                    .into_any_element()
            }
            state => {
                let (icon, colour) = match state {
                    StepState::Done => (icons::CHECK, t.added),
                    StepState::Failed => (icons::ALERT, t.danger.readable_on(t.bg_elev)),
                    _ => (icons::MINUS, t.text_faint),
                };
                icons::icon(icon, 12.0).flex_none().text_color(hsla(colour)).into_any_element()
            }
        };
        let says = match step.state {
            StepState::Waits => "waits".to_owned(),
            StepState::Stopped => "stopped".to_owned(),
            _ => step.now.clone(),
        };
        let quiet = matches!(step.state, StepState::Waits | StepState::Stopped);
        let (flow, id) = (task.id.clone(), step.id.clone());
        let mut tip = vec![step.name.clone()];
        tip.extend(step.model.clone());
        tip.extend(step.tokens.filter(|n| *n > 0).map(|n| format!("{} tokens", tokens_words(n))));
        let body = line
            .id(named("step"))
            .debug_selector(move || format!("chat-flow-step-{i}"))
            .when_some(id, |d, id| {
                d.cursor_pointer().hover(|s| s.bg(hsla(t.hover))).on_click(cx.listener(
                    move |_, _, _, cx| {
                        let (flow, id) = (flow.clone(), id.clone());
                        cx.emit(ChatEvent::Asks(ChatAsks::Step { flow, id }));
                    },
                ))
            })
            .child(mark)
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.45))
                    .truncate()
                    .text_color(hsla(if quiet { t.text_faint } else { t.text }))
                    .child(step.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(if step.state == StepState::Failed {
                        t.danger.readable_on(t.bg_elev)
                    } else {
                        t.text_dim
                    }))
                    .child(says),
            )
            .children(took(step, now).map(|ms| {
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(took_words(ms))
            }));
        Tip::new(named("tip"), tip.join(" \u{b7} "), body).into_any_element()
    }

    /// The conversation of a workflow's agent is read: its page shows. `None`: it wrote none yet.
    pub(crate) fn shows_step(
        &mut self,
        flow: &str,
        id: &str,
        past: Option<Past>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = self.place.as_deref() == Some(id);
        let Some(past) = past else {
            if !again {
                flash_refused(window, cx, "Nothing written yet");
            }
            return;
        };
        self.talk.engine.set_now(epoch_now_ms());
        self.talk.engine.read_step(flow, id, &past);
        self.changed(cx);
        if !again && self.chat().task(id).is_some() {
            self.go_to(Some(id.to_owned()), cx);
        }
    }

    /// While the page of a workflow's agent shows, what it wrote since is read now and then.
    pub(super) fn follow_step(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.place.as_deref().and_then(|id| self.chat().task(id)) else { return };
        let Some(flow) = task.step_of.clone() else { return };
        // A reader further up is not disturbed: its rows are all new each time.
        let due = (epoch_now_ms() / 1000).is_multiple_of(3);
        if due && task.status.runs() && self.list.is_following_tail() {
            let id = task.id.clone();
            cx.emit(ChatEvent::Asks(ChatAsks::Step { flow, id }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(phase: Option<usize>, state: StepState) -> Step {
        Step {
            name: "a".into(),
            phase,
            state,
            id: None,
            model: None,
            now: String::new(),
            started: Some(1000),
            ms: None,
            tokens: None,
        }
    }

    /// WHEN agents of a phase are done THEN its stroke fills by as many; one that failed says so.
    #[test]
    fn a_phase_fills_as_its_agents_finish() {
        let t = &trunkr_core::chrome::ChromeTheme::GRAPHITE;
        let mut flow = Flow { phases: vec!["Look".into(), "Build".into()], steps: Vec::new() };
        assert_eq!(stroke_of(&flow, Some(0), t).0, 0.0);
        flow.steps = vec![step(Some(0), StepState::Done), step(Some(0), StepState::Runs)];
        assert_eq!(stroke_of(&flow, Some(0), t), (0.5, t.accent));
        flow.steps[1].state = StepState::Done;
        assert_eq!(stroke_of(&flow, Some(0), t), (1.0, t.text));
        flow.steps[1].state = StepState::Failed;
        assert_eq!(stroke_of(&flow, Some(0), t), (1.0, t.danger.visible_on(t.bg_elev)));
        assert_eq!(phases(&flow).len(), 2);
        flow.steps.push(step(None, StepState::Waits));
        assert_eq!(phases(&flow).last().unwrap().0, None);
    }

    #[test]
    fn only_what_ran_has_a_time() {
        let mut one = step(None, StepState::Runs);
        assert_eq!(took(&one, 9000), Some(8000));
        one.state = StepState::Stopped;
        assert_eq!(took(&one, 9000), None);
        one.ms = Some(4000);
        assert_eq!(took(&one, 9000), Some(4000));
    }
}
