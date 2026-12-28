//! The rows of a conversation: a message of the user's, a turn's bar, the agent's words, what it
//! did in one line each, a change with its lines, a subagent.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use trunkr_chat::model::{
    Chat, FileChange, Kind, Level, Live, Outcome, Sent, TaskStatus, Thread, Tool, ToolKind,
    ToolStatus,
};
use trunkr_chat::rows::{self, Folds, Row, time_words};
use trunkr_chat::tool::verb;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{IconButton, IconKind, Pressed, Tip, cut_text, hsla, mono_font};

use super::ChatView;
use super::rich::Paper;
use crate::icons;

/// The lines of a change that show before it is opened.
const DIFF_SHOWN: usize = 14;
/// The same while it is open: more than that is read in an editor.
const DIFF_OPEN: usize = 600;
/// A message of the user's longer than this folds.
const LONG_MESSAGE: usize = 1800;
/// Files named under a turn before the list is opened.
const FILES_SHOWN: usize = 5;

/// The room over a row.
pub(super) fn gap(row: &Row) -> f32 {
    match row {
        Row::User(_) => tokens::SPACE_XL,
        Row::Bar { .. } => tokens::SPACE_SM,
        Row::Step { inside: true, .. } => 2.0,
        Row::Run { .. } | Row::Step { .. } => tokens::SPACE_SM,
        _ => tokens::SPACE_MD,
    }
}

/// A number that changes with whatever makes a row higher or lower.
pub(super) fn weight(chat: &Chat, thread: &Thread, folds: &Folds, row: &Row) -> u64 {
    let entry = |id: &u64| thread.entry(*id).map(|e| (&e.kind, folds.open.contains(id)));
    match row {
        Row::User(id) | Row::Text(id) | Row::Notice(id) | Row::Step { id, .. } => match entry(id) {
            Some((Kind::User { text, sent, images }, open)) => {
                (text.len() as u64) << 4
                    | (*sent as u64) << 1
                    | u64::from(open)
                    | (*images as u64) << 40
            }
            Some((Kind::Text { text, .. } | Kind::Notice { text, .. }, _)) => text.len() as u64,
            Some((Kind::Thought { text, .. }, open)) => {
                if open {
                    text.len() as u64 + 1
                } else {
                    0
                }
            }
            Some((Kind::Tool(tool), open)) => {
                let lines: usize = tool.changes.iter().map(|c| c.lines.len() + 1).sum();
                let out = if open { tool.output.len() + tool.detail.len() + 1 } else { 0 };
                let task = chat.task_of_tool(&tool.id).map_or(0, |t| t.status as u64 + 1);
                (out as u64) << 20 | (lines as u64) << 6 | (tool.status as u64) << 3 | task
            }
            _ => 0,
        },
        Row::Changes(turn) => rows::changed(chat, *turn).len() as u64,
        _ => 0,
    }
}

pub(super) fn tool_icon(kind: ToolKind) -> &'static [u8] {
    match kind {
        ToolKind::Shell => icons::SHELL,
        ToolKind::Edit => icons::PENCIL,
        ToolKind::Read => icons::FILE,
        ToolKind::Search => icons::SEARCH,
        ToolKind::Web => icons::GLOBE,
        ToolKind::Agent => icons::AGENT,
        ToolKind::Skill => icons::BOLT,
        ToolKind::Mcp => icons::PLUG,
        ToolKind::Todo => icons::NOTE,
        ToolKind::Other => icons::WRENCH,
    }
}

/// `+12 −4` in their colours.
pub(super) fn counts(added: usize, removed: usize, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(6.0))
        .when(added > 0, |d| d.child(div().text_color(hsla(t.added)).child(format!("+{added}"))))
        .when(removed > 0, |d| {
            d.child(div().text_color(hsla(t.danger)).child(format!("\u{2212}{removed}")))
        })
}

fn chevron(open: bool, t: &ChromeTheme) -> impl IntoElement {
    let icon = if open { icons::CHEVRON } else { icons::RIGHT };
    icons::icon(icon, 12.0).flex_none().text_color(hsla(t.text_faint))
}

impl ChatView {
    fn toggle(&mut self, id: u64, cx: &mut Context<Self>) {
        self.folds().toggle(id);
        self.lay_out();
        cx.notify();
    }

    fn toggle_turn(&mut self, turn: u64, open: bool, cx: &mut Context<Self>) {
        self.folds().turns.insert(turn, !open);
        self.list.pause_following_tail();
        self.lay_out();
        cx.notify();
    }

    fn is_open(&self, id: u64) -> bool {
        self.folds.get(&self.place).is_some_and(|f| f.open.contains(&id))
    }

    pub(super) fn render_row(
        &mut self,
        row: &Row,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = p.t;
        let kind = |this: &Self, id: u64| {
            let thread = this.chat().thread_of(this.place.as_deref())?;
            thread.entry(id).map(|e| e.kind.clone())
        };
        match row {
            Row::Cut => div()
                .text_center()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("Earlier messages are not shown")
                .into_any_element(),
            Row::User(id) => match kind(self, *id) {
                Some(Kind::User { text, images, sent }) => {
                    self.render_user(*id, &text, images, sent, p, cx)
                }
                _ => div().into_any_element(),
            },
            Row::Text(id) => match kind(self, *id) {
                Some(Kind::Text { text, open }) => self.render_text(*id, &text, open, p, cx),
                _ => div().into_any_element(),
            },
            Row::Bar { turn, folds, open } => self.render_bar(*turn, *folds, *open, t, cx),
            Row::Run { first, last, open } => self.render_run(*first, *last, *open, t, cx),
            Row::Step { id, inside } => match kind(self, *id) {
                Some(Kind::Tool(tool)) => self.render_tool(*id, &tool, *inside, p, cx),
                Some(Kind::Thought { text, open, ms }) => {
                    self.render_thought(*id, &text, open, ms, *inside, p, cx)
                }
                _ => div().into_any_element(),
            },
            Row::Notice(id) => match kind(self, *id) {
                Some(Kind::Notice { text, level }) => render_notice(&text, level, p),
                _ => div().into_any_element(),
            },
            Row::Compacted(id) => {
                let sizes = match kind(self, *id) {
                    Some(Kind::Compacted { before: Some(b), after: Some(a) }) => {
                        format!(" \u{b7} {} \u{2192} {}", tokens_words(b), tokens_words(a))
                    }
                    _ => String::new(),
                };
                let line = || div().flex_1().h(px(1.0)).bg(hsla(t.border));
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_MD))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(line())
                    .child(format!("Conversation summarised{sizes}"))
                    .child(line())
                    .into_any_element()
            }
            Row::Changes(turn) => self.render_changes(*turn, t, cx),
        }
    }

    fn render_user(
        &self,
        id: u64,
        text: &str,
        images: usize,
        sent: Sent,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = p.t;
        let long = text.len() > LONG_MESSAGE || text.lines().count() > 24;
        let open = self.is_open(id);
        let shown = if long && !open {
            let head: Vec<&str> = text.lines().take(12).collect();
            trunkr_chat::model::prefix(&head.join("\n"), LONG_MESSAGE / 2).to_owned() + "\u{2026}"
        } else {
            text.to_owned()
        };
        let state = match sent {
            Sent::Waiting => Some("Not read yet"),
            Sent::Unread => Some("Not read"),
            Sent::Read => None,
        };
        let group = SharedString::from(format!("user-{id}"));
        let pictures = match images {
            0 => None,
            1 => Some("1 picture".to_owned()),
            n => Some(format!("{n} pictures")),
        };
        div()
            .group(group.clone())
            .w_full()
            .flex()
            .flex_col()
            .items_end()
            .child(
                div()
                    .max_w(relative(0.86))
                    .px(px(14.0))
                    .py(px(9.0))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
                    .bg(hsla(t.bg_active))
                    .when(sent != Sent::Read, |d| d.opacity(0.7))
                    .when(!shown.is_empty(), |d| {
                        d.child(p.rich(&trunkr_chat::text::plain(&shown), false, t.text))
                    })
                    .when_some(pictures, |d, words| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(tokens::UI_FONT_XS))
                                .text_color(hsla(t.text_dim))
                                .child(icons::icon(icons::IMAGE, 14.0).text_color(hsla(t.text_dim)))
                                .child(words),
                        )
                    })
                    .when(long, |d| {
                        d.child(
                            trunkr_ui::link(div().id("more"), t)
                                .text_size(px(tokens::UI_FONT_XS))
                                .child(if open { "Show less" } else { "Show all" })
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx))),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .children(state)
                    .child(copy_button(("copy-user", id), text, group)),
            )
            .into_any_element()
    }

    fn render_text(
        &self,
        id: u64,
        text: &str,
        open: bool,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let blocks = self.page(id, text);
        let group = SharedString::from(format!("said-{id}"));
        div()
            .group(group.clone())
            .relative()
            .w_full()
            .child(p.blocks(&blocks, cx))
            .when(!open, |d| {
                d.child(div().absolute().right(px(-26.0)).top(px(-1.0)).child(copy_button(
                    ("copy-said", id),
                    text,
                    group,
                )))
            })
            .into_any_element()
    }

    /// `▾ Working · 1:24` and `▸ Worked for 1:24`.
    fn render_bar(
        &self,
        turn: u64,
        folds: bool,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self.chat();
        let Some(at) = chat.thread.turn(turn) else { return div().into_any_element() };
        let took = |to: Option<u64>| {
            let ms = to?.checked_sub(at.started?)?;
            (ms >= 1000).then(|| time_words(ms))
        };
        let runs = at.outcome.is_none() && chat.working();
        let (words, colour) = match at.outcome {
            None if runs => {
                let doing = match &chat.live {
                    _ if !chat.asks.is_empty() => "Waiting for you".to_owned(),
                    Live::Thinking => "Thinking".to_owned(),
                    Live::Writing => "Writing".to_owned(),
                    Live::Compacting => "Summarising".to_owned(),
                    Live::Stopping => "Stopping".to_owned(),
                    Live::Retry { why, attempt, of, .. } => {
                        format!("{why}. Trying again, {attempt} of {of}")
                    }
                };
                let doing =
                    if doing == "Thinking" && tool_runs(chat) { "Working".into() } else { doing };
                let clock = took(Some(epoch_now_ms()));
                (join(doing, clock), t.text_dim)
            }
            None => ("Working".to_owned(), t.text_dim),
            Some(Outcome::Done) => (
                took(at.ended).map_or("Worked".to_owned(), |time| format!("Worked for {time}")),
                t.text_dim,
            ),
            Some(Outcome::Stopped) => (
                took(at.ended).map_or("Stopped".to_owned(), |time| format!("Stopped after {time}")),
                t.text_dim,
            ),
            Some(Outcome::Failed) => (join("Broke off".to_owned(), took(at.ended)), t.danger),
        };
        let asks = runs && !chat.asks.is_empty();
        div()
            .id(("bar", turn))
            .debug_selector(|| "chat-turn".into())
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if asks { t.warning.readable_on(t.bg) } else { colour }))
            .when(runs && !asks, |d| {
                d.child(trunkr_ui::motion::spinner("turn-spin", 12.0, hsla(t.text_dim), cx))
            })
            .when(folds, |d| {
                d.cursor_pointer()
                    .child(chevron(open, t))
                    .hover(|s| s.text_color(hsla(t.text)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_turn(turn, open, cx)))
            })
            .child(words)
            .into_any_element()
    }

    fn render_run(
        &self,
        first: u64,
        last: u64,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(thread) = self.chat().thread_of(self.place.as_deref()) else {
            return div().into_any_element();
        };
        let words = rows::run_words(thread, first, last);
        div()
            .id(("run", first))
            .debug_selector(|| "chat-run".into())
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.list.pause_following_tail();
                this.toggle(first, cx);
            }))
            .child(chevron(open, t))
            .when(words.runs, |d| {
                d.child(trunkr_ui::motion::spinner(("run-spin", first), 12.0, hsla(t.text_dim), cx))
            })
            .child(cut_text(("run-words", first), words.text))
            .when(words.failed > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(hsla(t.danger.readable_on(t.bg)))
                        .child(format!("{} failed", words.failed)),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_thought(
        &self,
        id: u64,
        text: &str,
        runs: bool,
        ms: Option<u64>,
        inside: bool,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = p.t;
        let open = self.is_open(id) && !text.trim().is_empty();
        let words = if runs { "Thinking".to_owned() } else { rows::thought_words(ms) };
        let blocks = open.then(|| self.page(id, text));
        div()
            .when(inside, |d| d.pl(px(18.0)))
            .child(
                div()
                    .id(("thought", id))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim))
                    .when(!text.trim().is_empty(), |d| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(hsla(t.text)))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx)))
                            .child(chevron(open, t))
                    })
                    .child(words),
            )
            .when_some(blocks, |d, blocks| {
                d.child(
                    div()
                        .mt(px(tokens::SPACE_XS))
                        .pl(px(tokens::SPACE_MD))
                        .border_l_2()
                        .border_color(hsla(t.border))
                        .text_size(px(tokens::UI_FONT_SM))
                        .opacity(0.8)
                        .child(p.blocks(&blocks, cx)),
                )
            })
            .into_any_element()
    }

    fn render_tool(
        &self,
        id: u64,
        tool: &Tool,
        inside: bool,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if tool.kind == ToolKind::Agent && self.chat().task_of_tool(&tool.id).is_some() {
            return self.render_agent(id, tool, p.t, cx);
        }
        if tool.kind == ToolKind::Edit && !tool.changes.is_empty() {
            let cards = tool.changes.iter().enumerate();
            return div()
                .flex()
                .flex_col()
                .gap(px(tokens::SPACE_SM))
                .children(cards.map(|(i, c)| self.render_change(id, i, tool, c, p, cx)))
                .into_any_element();
        }
        let t = p.t;
        let open = self.is_open(id);
        let runs = tool.status == ToolStatus::Running;
        let failed = tool.status == ToolStatus::Failed;
        let has = !tool.output.trim().is_empty() || !tool.detail.trim().is_empty();
        let code = matches!(tool.kind, ToolKind::Shell | ToolKind::Search);
        let tail = match (tool.status, tool.exit) {
            (ToolStatus::Failed, Some(code)) if code != 0 => Some(format!("exit {code}")),
            (ToolStatus::Failed, _) => Some("failed".to_owned()),
            (ToolStatus::Stopped, _) => Some("stopped".to_owned()),
            _ => tool.note.clone(),
        };
        let head = div()
            .id(("step", id))
            .debug_selector(|| "chat-step".into())
            .flex()
            .items_center()
            .gap(px(7.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .when(has, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(hsla(t.text)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx)))
            })
            .map(|d| match runs {
                true => d.child(trunkr_ui::motion::spinner(
                    ("step-spin", id),
                    12.0,
                    hsla(t.text_dim),
                    cx,
                )),
                false => d.child(
                    icons::icon(tool_icon(tool.kind), 14.0)
                        .flex_none()
                        .text_color(hsla(t.text_faint)),
                ),
            })
            .child(div().flex_none().child(verb(tool.kind, runs)))
            .child(
                cut_text(("step-title", id), tool.title.clone())
                    .min_w(px(0.0))
                    .text_color(hsla(t.text))
                    .when(code, |d| d.font_family(mono_font()).text_size(px(tokens::UI_FONT_XS))),
            )
            .when_some(tail, |d, words| {
                let colour = if failed { t.danger.readable_on(t.bg) } else { t.text_faint };
                d.child(div().flex_none().text_color(hsla(colour)).child(words))
            });
        div()
            .when(inside, |d| d.pl(px(18.0)))
            .child(head)
            .when(open && has, |d| d.child(self.render_tool_body(id, tool, p)))
            .into_any_element()
    }

    fn render_tool_body(&self, id: u64, tool: &Tool, p: &Paper<'_>) -> impl IntoElement + use<> {
        let t = p.t;
        let output = tool.output.trim_end();
        let copy = if output.is_empty() { &tool.detail } else { output };
        let group = SharedString::from(format!("out-{id}"));
        div()
            .group(group.clone())
            .relative()
            .mt(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg_elev))
            .child(
                div()
                    .id(("out-text", id))
                    .max_h(px(360.0))
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(relative(1.5))
                    .when(!tool.detail.trim().is_empty(), |d| {
                        d.child(p.code(tool.detail.trim_end().to_owned(), t.text_dim))
                    })
                    .when(!output.is_empty(), |d| {
                        let shown = trunkr_chat::claude::visible(output);
                        d.child(
                            div()
                                .when(!tool.detail.trim().is_empty(), |d| {
                                    d.mt(px(8.0))
                                        .pt(px(8.0))
                                        .border_t_1()
                                        .border_color(hsla(t.border))
                                })
                                .child(p.code(shown, t.text)),
                        )
                    })
                    .when(tool.output_cut, |d| {
                        d.child(
                            div()
                                .text_color(hsla(t.text_faint))
                                .child("The middle of it is left out"),
                        )
                    }),
            )
            .child(div().absolute().top(px(4.0)).right(px(4.0)).child(copy_button(
                ("copy-out", id),
                copy,
                group,
            )))
    }

    /// One changed file: its name, how much, and the lines.
    fn render_change(
        &self,
        id: u64,
        index: usize,
        tool: &Tool,
        change: &FileChange,
        p: &Paper<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = p.t;
        let open = self.is_open(id);
        let refused = tool.status == ToolStatus::Failed || tool.status == ToolStatus::Stopped;
        let most = match (refused, open) {
            (_, true) => DIFF_OPEN,
            (true, false) => 0,
            (false, false) => DIFF_SHOWN,
        };
        let total = change.lines.len();
        let path = change.path.clone();
        let line = change.lines.iter().find_map(|l| l.new_line);
        let more = total > DIFF_SHOWN || refused;
        div()
            .debug_selector(|| "chat-change".into())
            .w_full()
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(10.0))
                    .h(px(32.0))
                    .bg(hsla(t.bg_elev))
                    .text_size(px(tokens::UI_FONT_SM))
                    .child(match tool.status {
                        ToolStatus::Running => trunkr_ui::motion::spinner(
                            ("edit-spin", id),
                            12.0,
                            hsla(t.text_dim),
                            cx,
                        )
                        .into_any_element(),
                        _ => icons::icon(icons::PENCIL, 14.0)
                            .flex_none()
                            .text_color(hsla(t.text_dim))
                            .into_any_element(),
                    })
                    .child(
                        cut_text(("edit-path", id * 64 + index as u64), self.short(&path))
                            .min_w(px(0.0)),
                    )
                    .child(counts(change.added, change.removed, t))
                    .when(refused, |d| {
                        let words = if tool.status == ToolStatus::Failed {
                            "not changed"
                        } else {
                            "stopped"
                        };
                        d.child(div().flex_none().text_color(hsla(t.text_faint)).child(words))
                    })
                    .child(div().flex_1())
                    .child(
                        trunkr_ui::link(div().id(("edit-open", id * 64 + index as u64)), t)
                            .flex_none()
                            .text_size(px(tokens::UI_FONT_XS))
                            .child("Open")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_file(path.clone(), line, cx)
                            })),
                    ),
            )
            .when(most > 0, |d| d.child(p.diff(change, most, cx)))
            .when(open && !tool.output.trim().is_empty() && refused, |d| {
                d.child(
                    div()
                        .p(px(10.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .child(p.code(tool.output.trim_end().to_owned(), t.text_dim)),
                )
            })
            .when(more, |d| {
                let words = match open {
                    true => "Show less".to_owned(),
                    false if refused => "Show the change".to_owned(),
                    false => format!("Show {} more lines", total - DIFF_SHOWN),
                };
                d.child(
                    div()
                        .id(("edit-more", id * 64 + index as u64))
                        .px(px(10.0))
                        .py(px(4.0))
                        .border_t_1()
                        .border_color(hsla(t.border))
                        .cursor_pointer()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_dim))
                        .hover(|s| s.bg(hsla(t.hover)))
                        .child(words)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(id, cx))),
                )
            })
            .when(open && change.cut, |d| {
                d.child(
                    div()
                        .px(px(10.0))
                        .pb(px(6.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child("The rest is in the file"),
                )
            })
            .into_any_element()
    }

    /// A subagent as a card in the conversation: what it is to do, what it does now.
    fn render_agent(
        &self,
        id: u64,
        tool: &Tool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(task) = self.chat().task_of_tool(&tool.id) else {
            return div().into_any_element();
        };
        let place = task.id.clone();
        let runs = task.status.runs();
        div()
            .id(("agent", id))
            .debug_selector(|| "chat-agent".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .text_size(px(tokens::UI_FONT_SM))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to(Some(place.clone()), cx)))
            .child(self.task_mark(task, t, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(tokens::SPACE_SM))
                            .child(
                                cut_text(("agent-title", id), task.title.clone())
                                    .min_w(px(0.0))
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .children(task.role.clone().map(|role| {
                                div().flex_none().text_color(hsla(t.text_faint)).child(role)
                            })),
                    )
                    .when(runs && !task.now.is_empty(), |d| {
                        d.child(
                            cut_text(("agent-now", id), task.now.clone())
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
                    .child(super::tasks::facts(task)),
            )
            .child(icons::icon(icons::RIGHT, 12.0).flex_none().text_color(hsla(t.text_faint)))
            .into_any_element()
    }

    fn render_changes(&self, turn: u64, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let files = rows::changed(self.chat(), turn);
        // Its own number space: an entry's id is never this large.
        let fold = u64::MAX - turn;
        let open = self.is_open(fold);
        let (added, removed) = files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let words = match files.len() {
            1 => "1 file changed".to_owned(),
            n => format!("{n} files changed"),
        };
        let shown = if open { files.len() } else { FILES_SHOWN };
        let rest = files.len().saturating_sub(shown);
        div()
            .debug_selector(|| "chat-changes".into())
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_SM))
            .child(
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(10.0))
                    .py(px(6.0))
                    .child(div().font_weight(FontWeight::MEDIUM).child(words))
                    .child(counts(added, removed, t)),
            )
            .children(files.iter().take(shown).enumerate().map(|(i, file)| {
                let path = file.path.clone();
                div()
                    .id(("changed", i))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(10.0))
                    .py(px(3.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(t.hover)))
                    .child(
                        icons::icon(icons::FILE, 14.0).flex_none().text_color(hsla(t.text_faint)),
                    )
                    .child(cut_text(("changed-path", i), self.short(&file.path)).min_w(px(0.0)))
                    .child(counts(file.added, file.removed, t))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_file(path.clone(), None, cx)),
                    )
            }))
            .when(rest > 0, |d| {
                d.child(
                    trunkr_ui::link(div().id("changed-more"), t)
                        .px(px(10.0))
                        .py(px(3.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .child(format!("Show {rest} more"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle(fold, cx);
                            this.list.remeasure();
                        })),
                )
            })
            .child(div().h(px(4.0)))
            .into_any_element()
    }

    /// `path` as it reads from the folder the agent works in.
    pub(super) fn short(&self, path: &str) -> String {
        let folder = self.chat().cwd.clone();
        let folder = folder.unwrap_or_else(|| self.folder.to_string_lossy().into_owned());
        let (own, base) = (path.replace('\\', "/"), folder.replace('\\', "/"));
        let base = base.trim_end_matches('/');
        let same = own.get(..base.len()).is_some_and(|head| match cfg!(windows) {
            true => head.eq_ignore_ascii_case(base),
            false => head == base,
        });
        match own.get(base.len() + 1..).filter(|_| same && own.as_bytes()[base.len()] == b'/') {
            Some(rest) if !rest.is_empty() => rest.to_owned(),
            _ => own,
        }
    }
}

fn tool_runs(chat: &Chat) -> bool {
    let last = chat.thread.entries().iter().rev().take(16);
    last.into_iter().any(|e| matches!(&e.kind, Kind::Tool(t) if t.status == ToolStatus::Running))
}

fn join(words: String, more: Option<String>) -> String {
    match more {
        Some(more) => format!("{words} \u{b7} {more}"),
        None => words,
    }
}

/// `96k`, `1.2M`.
pub(super) fn tokens_words(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", (n + 500) / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn copy_button(
    id: (&'static str, u64),
    text: &str,
    group: SharedString,
) -> impl IntoElement + use<> {
    let text = text.to_owned();
    let button = IconButton::svg(id, IconKind::Nav, icons::COPY).on_press(
        move |_: &Pressed, window: &mut Window, cx: &mut gpui::App| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            trunkr_ui::flash(window, cx, "Copied");
        },
    );
    div().invisible().group_hover(group, |s| s.visible()).child(Tip::new(
        (id.0, id.1.wrapping_add(1 << 40)),
        "Copy",
        button,
    ))
}

fn render_notice(text: &str, level: Level, p: &Paper<'_>) -> AnyElement {
    let t = p.t;
    let colour = match level {
        Level::Quiet => t.text_dim,
        Level::Warning => t.warning.readable_on(t.bg),
        Level::Error => t.danger.readable_on(t.bg),
    };
    div()
        .flex()
        .gap(px(7.0))
        .text_size(px(tokens::UI_FONT_SM))
        .when(level != Level::Quiet, |d| {
            d.child(
                icons::icon(icons::ALERT, 14.0).flex_none().mt(px(3.0)).text_color(hsla(colour)),
            )
        })
        .child(div().flex_1().min_w(px(0.0)).child(p.plain(text.to_owned(), colour)))
        .into_any_element()
}

/// What a subagent's or a command's state is called.
pub(super) fn task_state(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Running => "Running",
        TaskStatus::Stopping => "Stopping",
        TaskStatus::Done => "Done",
        TaskStatus::Failed => "Failed",
        TaskStatus::Stopped => "Stopped",
    }
}

// ---- around the rows ---------------------------------------------------------------------------

impl ChatView {
    /// Nothing said yet.
    pub(super) fn render_empty(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        use trunkr_chat::model::Phase;
        let chat = self.chat();
        // Asked about its folder first, it does not start yet.
        let starting = chat.phase == Phase::Starting && chat.asks.is_empty();
        let words = match (&chat.phase, self.place.is_some()) {
            (_, true) => "Nothing said yet".to_owned(),
            (Phase::Starting, _) if starting => format!("Starting {}", self.agent.name),
            (Phase::Starting, _) => "Waits for your answer".to_owned(),
            (Phase::Ended(_), _) => format!("{} did not start", self.agent.name),
            _ => format!("Ask {} something", self.agent.name),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(tokens::SPACE_MD))
            .text_color(hsla(t.text_dim))
            .child(icons::agent_mark(self.agent.id, 34.0, icons::agent_colour(self.agent.id, t)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .when(starting, |d| {
                        d.child(trunkr_ui::motion::spinner(
                            "start-spin",
                            13.0,
                            hsla(t.text_dim),
                            cx,
                        ))
                    })
                    .child(words),
            )
            .into_any_element()
    }

    /// The way back to the newest message.
    pub(super) fn render_down(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .bottom(px(tokens::SPACE_SM))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("chat-down")
                    .debug_selector(|| "chat-down".into())
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.0))
                    .rounded_full()
                    .border_1()
                    .border_color(hsla(t.border))
                    .bg(hsla(t.bg_elev))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(t.bg_active)))
                    .child(icons::icon(icons::DOWN, 15.0).text_color(hsla(t.text)))
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_end(cx))),
            )
            .into_any_element()
    }

    /// Over a subagent's or a command's page: the way back, what it is, and its stop.
    pub(super) fn render_head(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.chat().task(self.place.as_deref()?)?;
        let stop = task.id.clone();
        let parent = task.parent.clone();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .h(px(38.0))
                .px(px(tokens::SPACE_SM))
                .border_b_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .child(Tip::new(
                    "chat-back-tip",
                    "Back (Esc)",
                    IconButton::svg("chat-back", IconKind::Nav, icons::BACK).on_press(
                        cx.listener(move |this, _, _, cx| this.go_to(parent.clone(), cx)),
                    ),
                ))
                .child(self.task_mark(task, t, cx))
                .child(
                    cut_text("chat-head", task.title.clone())
                        .flex_1()
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    div().flex_none().text_color(hsla(t.text_dim)).child(super::tasks::facts(task)),
                )
                .when(task.status == TaskStatus::Running, |d| {
                    d.child(
                        trunkr_ui::Button::new("chat-head-stop", "Stop")
                            .variant(trunkr_ui::ButtonVariant::Text)
                            .on_press(cx.listener(move |this, _, _, cx| this.stop_task(&stop, cx))),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_find(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let empty = find.field.read(cx).text(cx).trim().is_empty();
        let words = match find.hits.len() {
            _ if empty => String::new(),
            0 => "Nothing found".to_owned(),
            n => format!("{} of {n}", find.at + 1),
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .h(px(38.0))
                .px(px(tokens::SPACE_SM))
                .border_b_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .child(div().flex_1().child(find.field.clone()))
                .child(
                    div()
                        .flex_none()
                        .px(px(tokens::SPACE_SM))
                        .text_color(hsla(t.text_dim))
                        .child(words),
                )
                .child(
                    IconButton::svg("chat-find-up", IconKind::Nav, icons::UP)
                        .on_press(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    IconButton::svg("chat-find-down", IconKind::Nav, icons::DOWN)
                        .on_press(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(IconButton::close("chat-find-close", IconKind::Nav).on_press(cx.listener(
                    |this, _, window, cx| {
                        this.drop_find(cx);
                        window.focus(&gpui::Focusable::focus_handle(this, cx), cx);
                    },
                )))
                .into_any_element(),
        )
    }
}
