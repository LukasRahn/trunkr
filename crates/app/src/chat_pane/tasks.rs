//! What runs beside the conversation: the subagents and the background commands with what each
//! does now, for how long, and its way to its own page; and the agent's list of things to do.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative,
};
use trunkr_chat::model::{Chat, Task, TaskKind, TaskStatus, TodoState};
use trunkr_chat::rows::time_words;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{Button, ButtonVariant, IconButton, IconKind, Tip, cut_text, hsla, mono_font};

use super::ChatView;
use super::entry::{task_state, tokens_words};
use crate::icons;

/// `3 of 7 done · 1:24`: how long, how many tokens.
pub(super) fn facts(task: &Task) -> String {
    let end = if task.status.runs() { Some(epoch_now_ms()) } else { task.ended };
    let took = end.zip(task.started).and_then(|(end, start)| end.checked_sub(start));
    let mut parts = Vec::new();
    if !task.status.runs() || task.status == TaskStatus::Stopping {
        parts.push(task_state(task.status).to_owned());
    }
    parts.extend(took.filter(|ms| *ms >= 1000).map(time_words));
    parts.extend(task.tokens.filter(|n| *n > 0).map(|n| format!("{} tokens", tokens_words(n))));
    parts.join(" \u{b7} ")
}

/// Whether the list names it; a workflow has a line of its own.
pub(super) fn shows(task: &Task) -> bool {
    task.listed() && task.flow.is_none()
}

/// How many subagents and how many commands run.
pub(super) fn running(chat: &Chat) -> (usize, usize) {
    let of =
        |kind| chat.tasks.iter().filter(|t| shows(t) && t.kind == kind && t.status.runs()).count();
    (of(TaskKind::Agent), of(TaskKind::Command))
}

/// `2 subagents · 1 command`, or once none runs what there was since the user's last message.
pub(super) fn words(chat: &Chat) -> Option<String> {
    let all = |kind| {
        let now = chat.now_and_before().0;
        now.into_iter().filter(|t| shows(t) && t.kind == kind).count()
    };
    let say = |n: usize, one: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {one}s")),
    };
    let join = |a: Option<String>, b: Option<String>| {
        let parts: Vec<String> = a.into_iter().chain(b).collect();
        (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
    };
    let (agents, commands) = running(chat);
    match agents + commands {
        0 => {
            let (a, c) = (all(TaskKind::Agent), all(TaskKind::Command));
            join(say(a, "subagent"), say(c, "command")).map(|w| format!("{w} ended"))
        }
        _ => {
            join(say(agents, "subagent"), say(commands, "command")).map(|w| format!("{w} running"))
        }
    }
}

impl ChatView {
    /// The small sign of a task's state: turning, done, broken.
    pub(super) fn task_mark(
        &self,
        task: &Task,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let asks = self.chat().asks.iter().any(|a| a.task.as_deref() == Some(&task.id));
        let (icon, colour) = match task.status {
            _ if asks => (icons::ALERT, t.warning.readable_on(t.bg)),
            TaskStatus::Running | TaskStatus::Stopping => {
                let id =
                    gpui::ElementId::from(gpui::SharedString::from(format!("spin-{}", task.id)));
                return trunkr_ui::motion::spinner(id, 14.0, hsla(t.text_dim), cx)
                    .into_any_element();
            }
            TaskStatus::Done => (icons::CHECK, t.added),
            TaskStatus::Failed => (icons::ALERT, t.danger.readable_on(t.bg)),
            TaskStatus::Stopped => (icons::MINUS, t.text_faint),
        };
        icons::icon(icon, 14.0).text_color(hsla(colour)).into_any_element()
    }

    /// The list over the message field.
    pub(super) fn render_tasks(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.chat();
        // What runs on top, the newest first; then what ended, and folded what is long over.
        let (now, before) = chat.now_and_before();
        let mut now: Vec<&Task> = now.into_iter().filter(|t| shows(t)).rev().collect();
        now.sort_by_key(|t| !t.status.runs());
        let before: Vec<&Task> = before.into_iter().filter(|t| shows(t)).rev().collect();
        let (first, open) = (now.len(), self.tasks_before);
        let (agents, commands) = running(chat);
        let stoppable = agents + commands;
        panel("chat-tasks", t)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(30.0))
                    .px(px(10.0))
                    .text_color(hsla(t.text_dim))
                    .child(div().flex_1().child(words(chat).unwrap_or_default()))
                    .when(stoppable > 1, |d| {
                        d.child(
                            Button::new("stop-all", "Stop all")
                                .variant(ButtonVariant::Text)
                                .on_press(cx.listener(|this, _, _, cx| {
                                    let runs =
                                        |t: &&Task| shows(t) && t.status == TaskStatus::Running;
                                    let ids: Vec<String> = this
                                        .chat()
                                        .tasks
                                        .iter()
                                        .filter(runs)
                                        .map(|t| t.id.clone())
                                        .collect();
                                    ids.iter().for_each(|id| this.stop_task(id, cx));
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("task-list")
                    .max_h(px(260.0))
                    .overflow_y_scroll()
                    .children(now.iter().enumerate().map(|(i, task)| self.task_row(i, task, t, cx)))
                    .when(!before.is_empty(), |d| {
                        d.child(self.before_row(before.len(), open, t, cx))
                    })
                    .when(open, |d| {
                        d.children(
                            before
                                .iter()
                                .enumerate()
                                .map(|(i, task)| self.task_row(first + i, task, t, cx)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// `12 earlier`: a click shows them too.
    fn before_row(
        &self,
        n: usize,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("tasks-before")
            .debug_selector(|| "tasks-before".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(28.0))
            .px(px(10.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
            .child(icons::icon(if open { icons::CHEVRON } else { icons::RIGHT }, 11.0))
            .child(format!("{n} earlier"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.tasks_before = !this.tasks_before;
                cx.notify();
            }))
            .into_any_element()
    }

    fn task_row(
        &self,
        i: usize,
        task: &Task,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (place, stop) = (task.id.clone(), task.id.clone());
        let command = task.kind == TaskKind::Command;
        let now = match (&task.result, task.status.runs()) {
            (Some(result), false) => result.lines().next().unwrap_or_default().to_owned(),
            _ => task.now.clone(),
        };
        div()
            .id(("task", i))
            .debug_selector(move || format!("chat-task-{i}"))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(10.0))
            .py(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to(Some(place.clone()), cx)))
            .child(self.task_mark(task, t, cx))
            .child(
                icons::icon(if command { icons::SHELL } else { icons::AGENT }, 14.0)
                    .text_color(hsla(t.text_faint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(tokens::SPACE_SM))
                            .child(
                                cut_text(("task-title", i), task.title.clone())
                                    .when(command, |d| d.font_family(mono_font())),
                            )
                            .children(task.role.clone().map(|role| {
                                div().flex_none().text_color(hsla(t.text_faint)).child(role)
                            })),
                    )
                    .when(!now.is_empty(), |d| {
                        d.child(
                            cut_text(("task-now", i), now)
                                .text_size(px(tokens::UI_FONT_XS))
                                .text_color(hsla(t.text_dim)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(facts(task)),
            )
            .when(task.status == TaskStatus::Running, |d| {
                d.child(Tip::new(
                    ("task-stop-tip", i),
                    "Stop",
                    IconButton::svg(("task-stop", i), IconKind::Nav, icons::OFF).on_press(
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop_task(&stop, cx)
                        }),
                    ),
                ))
            })
            .into_any_element()
    }

    pub(super) fn render_todos(&self, t: &ChromeTheme) -> AnyElement {
        panel("chat-todos", t)
            .child(div().id("todo-list").max_h(px(260.0)).overflow_y_scroll().py(px(6.0)).children(
                self.chat().todos.iter().enumerate().map(|(i, todo)| {
                    let (icon, colour, words) = match todo.state {
                        TodoState::Done => (icons::CHECK, t.added, t.text_faint),
                        TodoState::Doing => (icons::RIGHT, t.accent, t.text),
                        TodoState::Open => (icons::MINUS, t.text_faint, t.text_dim),
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_SM))
                        .px(px(10.0))
                        .py(px(3.0))
                        .child(icons::icon(icon, 13.0).text_color(hsla(colour)))
                        .child(
                            cut_text(("todo", i), todo.text.clone())
                                .text_color(hsla(words))
                                .when(todo.state == TodoState::Doing, |d| {
                                    d.font_weight(FontWeight::MEDIUM)
                                }),
                        )
                }),
            ))
            .into_any_element()
    }

    /// A background command's own page: what it is and what it has written.
    pub(super) fn render_output(&mut self, t: &ChromeTheme, _cx: &mut Context<Self>) -> AnyElement {
        let Some(task) = self.place.as_deref().and_then(|id| self.chat().task(id)) else {
            return div().into_any_element();
        };
        let output = trunkr_chat::claude::visible(task.output.trim_end());
        let empty = output.is_empty();
        let words = match (empty, task.status.runs()) {
            (true, true) => "Nothing written yet".to_owned(),
            (true, false) => "It wrote nothing".to_owned(),
            _ => output,
        };
        div()
            .id("chat-output")
            .debug_selector(|| "chat-output".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.output_scroll)
            .p(px(tokens::SPACE_LG))
            .font_family(mono_font())
            .text_size(px(self.size - 1.0))
            .line_height(relative(1.5))
            .child(
                div()
                    .mb(px(tokens::SPACE_MD))
                    .text_color(hsla(t.text_dim))
                    .child(task.title.clone()),
            )
            .when(task.output_cut, |d| {
                d.child(div().text_color(hsla(t.text_faint)).child("The middle of it is left out"))
            })
            .child(div().text_color(hsla(if empty { t.text_faint } else { t.text })).child(words))
            .when_some(task.result.clone().filter(|_| !task.status.runs()), |d, result| {
                d.child(div().mt(px(tokens::SPACE_MD)).text_color(hsla(t.text_dim)).child(result))
            })
            .into_any_element()
    }
}

/// A box over the message field.
pub(super) fn panel(id: &'static str, t: &ChromeTheme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .border_1()
        .border_color(hsla(t.border))
        .bg(hsla(t.bg_elev))
        .text_size(px(tokens::UI_FONT_SM))
        .overflow_hidden()
}
