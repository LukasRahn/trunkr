//! The end of a turn in one line: when, how long, what changed. It opens into the whole of what the
//! turn did. And the line where the user stopped looking.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use trunkr_chat::model::{Kind, Outcome, ToolStatus};
use trunkr_chat::rows::{self, Row, end_fold, took_words, whole_fold};
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{IconButton, IconKind, Tip, cut_text, hsla, mono_font};

use super::entry::counts;
use super::marks::{Mood, WAITED, stroke};
use super::{ChatEvent, ChatView};
use crate::icons;

/// Rows of an opened end before the rest is a number.
const SHOWN: usize = 8;
/// And with all of them.
const WHOLE: usize = 200;
/// What waited unseen for less than this needs no line.
const LEFT: u64 = 120_000;

/// What came while nobody looked: a change that no frame drew before the next one came was not
/// seen. The time counts from the first of them.
#[derive(Default)]
pub(super) struct Away {
    /// The newest entry in the last frame.
    seen: Option<u64>,
    /// Something changed after that frame, first at this time.
    unseen: Option<u64>,
    /// The line: after which entry, and since when.
    pub since: Option<(u64, u64)>,
}

impl Away {
    pub(super) fn changed(&mut self, now: u64) {
        self.unseen.get_or_insert(now);
    }

    /// A frame draws it; `last` is its newest entry. Whether the line came.
    pub(super) fn looked(&mut self, last: Option<u64>, now: u64) -> bool {
        let (was, unseen) = (std::mem::replace(&mut self.seen, last), self.unseen.take());
        match was.zip(unseen).zip(last) {
            Some(((entry, at), last)) if now.saturating_sub(at) >= LEFT && last > entry => {
                self.since = Some((entry, at));
                true
            }
            _ => false,
        }
    }
}

impl ChatView {
    /// The agent's last words of `turn`, and their entry.
    pub(super) fn answer_of(&self, turn: u64) -> Option<(u64, String)> {
        let entries = self.chat().thread.entries().iter().rev();
        entries.skip_while(|e| e.turn > turn).take_while(|e| e.turn == turn).find_map(|e| match &e
            .kind
        {
            Kind::Text { text, .. } if !text.trim().is_empty() => Some((e.id, text.clone())),
            _ => None,
        })
    }

    pub(super) fn render_end(
        &self,
        turn: u64,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self.chat();
        let Some(at) = chat.thread.turn(turn).cloned() else { return div().into_any_element() };
        let did = self.did(turn);
        let (files, (added, removed)) = (&did.counts, did.sum());
        let ms = at.ended.zip(at.started).and_then(|(to, from)| to.checked_sub(from));
        let mood = Mood::of(at.outcome, at.waited, !files.is_empty());
        let state = match at.outcome {
            Some(Outcome::Failed) => Some(("failed".to_owned(), t.danger.readable_on(t.bg))),
            _ if at.waited >= WAITED => {
                let words = format!("waited {} for you", took_words(at.waited / 60_000 * 60_000));
                Some((words, t.warning.readable_on(t.bg)))
            }
            Some(Outcome::Stopped) => Some(("stopped".to_owned(), t.text_dim)),
            _ => None,
        };
        let narrow = self.body.get().size.width;
        let has = !files.is_empty() || !rows::commands(chat, turn).is_empty();
        let answer = self.answer_of(turn);
        let here = self.over_turn == Some(turn);
        let pinned = answer.as_ref().is_some_and(|(id, _)| self.pins.has(chat, *id));
        let time = div()
            .debug_selector(|| "chat-time".into())
            .child(at.ended.and_then(when::clock).unwrap_or_default());
        let time = match at.started.zip(at.ended).and_then(|(a, b)| when::span(a, b)) {
            Some(tip) => Tip::new(("end-tip", turn), tip, time).into_any_element(),
            None => time.into_any_element(),
        };
        let words = match files.len() {
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        let took = ms.filter(|ms| *ms >= 1000);
        // What follows keeps clear of the time, and where there is none the stroke does.
        let after = if took.is_some() { tokens::SPACE_MD } else { 0.0 };
        let line = div()
            .id(("end", turn))
            .debug_selector(|| "chat-end".into())
            .flex()
            .items_center()
            .h(px(28.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .when(has, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    this.list.pause_following_tail();
                    this.toggle(end_fold(turn), cx)
                }))
            })
            .child(div().flex_none().child(time))
            .child(stroke(ms, mood.colour(t)).mx(px(tokens::SPACE_SM)))
            .children(took.map(|ms| div().flex_none().child(took_words(ms))))
            .when(!files.is_empty() && narrow > px(300.0), |d| {
                let ground = hsla(t.hover);
                let changes = div()
                    .id(("end-changes", turn))
                    .debug_selector(|| "chat-changes".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(22.0))
                    .px(px(6.0))
                    // Its words stand where they would without the room around them.
                    .ml(px(after - 6.0))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                    .cursor_pointer()
                    .hover(move |s| s.bg(ground))
                    .child(div().text_color(hsla(t.text_dim)).child(words))
                    .when(narrow > px(380.0), |d| d.child(counts(added, removed, t)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_changes(turn, None, window, cx)
                    }));
                d.child(Tip::new(("end-changes-tip", turn), "Show the changes", changes))
            })
            .children(self.render_checked(
                turn,
                narrow.into(),
                files.is_empty() && took.is_none(),
                t,
                cx,
            ))
            .children(self.render_waiting(turn, t, cx))
            .children(state.map(|(words, colour)| {
                div().flex_none().ml(px(tokens::SPACE_MD)).text_color(hsla(colour)).child(words)
            }))
            .when(pinned, |d| {
                d.child(div().flex_none().ml(px(tokens::SPACE_MD)).size(px(4.0)).bg(hsla(t.text)))
            })
            .when(has && (here || open), |d| {
                let icon = if open { icons::CHEVRON } else { icons::RIGHT };
                d.child(icons::icon(icon, 11.0).ml(px(6.0)).text_color(hsla(t.text_faint)))
            })
            .child(div().flex_1())
            // Their room is always kept: nothing moves as the pointer comes.
            .when_some(answer, |d, (id, text)| {
                d.child(self.render_acts(id, text, pinned, cx).when(!here, |d| d.invisible()))
            });
        div()
            .child(line)
            .when(open && has, |d| d.child(self.render_receipt(turn, t, cx)))
            .into_any_element()
    }

    fn render_acts(
        &self,
        id: u64,
        text: String,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let copy = text.clone();
        let act = |name: &'static str, tip: &'static str, icon| {
            (IconButton::svg((name, id), IconKind::Nav, icon), (tip, id), tip)
        };
        let wrap = |(button, id, tip): (IconButton, _, &'static str)| Tip::new(id, tip, button);
        let (reply, a, b) = act("reply", "Reply", icons::REPLY);
        let reply =
            reply.on_press(cx.listener(move |this, _, window, cx| this.quote(&text, window, cx)));
        let (copier, c, d) = act("copy", "Copy", icons::COPY);
        let copier = copier.on_press(cx.listener(move |_, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
            cx.emit(ChatEvent::Copied);
        }));
        let (pin, e, f) = act("pin", if pinned { "Unpin" } else { "Pin" }, icons::PIN);
        let pin = pin.on_press(cx.listener(move |this, _, _, cx| this.toggle_pin(id, cx)));
        div()
            .flex()
            .flex_none()
            .child(wrap((reply, a, b)))
            .child(wrap((copier, c, d)))
            .child(wrap((pin, e, f)))
    }

    /// The whole of what `turn` did: its files, its commands.
    fn render_receipt(&self, turn: u64, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let did = self.did(turn);
        let files = &did.counts;
        let commands = rows::commands(self.chat(), turn);
        let folds = self.folds.get(&self.place);
        let whole = folds.is_some_and(|folds| folds.open.contains(&whole_fold(turn)));
        let most = if whole { WHOLE } else { SHOWN };
        let all = files.len() + commands.len();
        let shown = files.len().min(most);
        let rest = all.saturating_sub(most);
        let row = |id: (&'static str, usize)| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .h(px(28.0))
                .px(px(tokens::SPACE_SM))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)))
        };
        div()
            .debug_selector(|| "chat-receipt".into())
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border))
            .p(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .children(files.iter().take(shown).enumerate().map(|(i, file)| {
                let path = file.path.clone();
                row(("changed", i))
                    .child(
                        icons::icon(icons::FILE, 13.0).flex_none().text_color(hsla(t.text_faint)),
                    )
                    .child(
                        cut_text(("changed-path", i), self.short_now(&file.path))
                            .flex_1()
                            .min_w(px(0.0)),
                    )
                    .child(counts(file.added, file.removed, t))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_changes(turn, Some(&path), window, cx);
                    }))
            }))
            .when(!files.is_empty() && !commands.is_empty(), |d| {
                d.child(div().h(px(1.0)).my(px(tokens::SPACE_XS)).bg(hsla(t.border)))
            })
            .children(commands.iter().take(most - shown).enumerate().map(|(i, tool)| {
                let id = tool.id.clone();
                let failed = tool.status == ToolStatus::Failed;
                let (words, colour) = match tool.status {
                    ToolStatus::Failed => ("failed", t.danger.readable_on(t.bg)),
                    ToolStatus::Stopped => ("stopped", t.text_faint),
                    ToolStatus::Running => ("runs", t.text_faint),
                    ToolStatus::Done => ("ok", t.text_faint),
                };
                row(("ran", i))
                    .child(
                        icons::icon(icons::SHELL, 13.0).flex_none().text_color(hsla(t.text_faint)),
                    )
                    .child(
                        cut_text(("ran-line", i), SharedString::from(tool.title.clone()))
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family(mono_font()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .when(failed, |d| d.font_weight(gpui::FontWeight::MEDIUM))
                            .text_color(hsla(colour))
                            .child(words),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let entry = this
                            .chat()
                            .thread
                            .entries()
                            .iter()
                            .rev()
                            .find(|e| matches!(&e.kind, Kind::Tool(t) if t.id == id));
                        if let Some(entry) = entry.map(|e| e.id) {
                            this.folds().open.insert(entry);
                            this.lay_out();
                            this.scrolled_by_hand();
                            this.reveal(entry);
                            cx.notify();
                        }
                    }))
            }))
            .when(rest > 0 || !files.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(28.0))
                        .px(px(tokens::SPACE_SM))
                        .text_color(hsla(t.text_faint))
                        .when(rest > 0, |d| {
                            let words = div()
                                .id("end-more")
                                .debug_selector(|| "chat-more".into())
                                .child(format!("{rest} more"));
                            d.child(if whole {
                                words
                            } else {
                                words
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(hsla(t.text)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle(whole_fold(turn), cx)
                                    }))
                            })
                        })
                        .child(div().flex_1())
                        .when(!files.is_empty(), |d| {
                            d.child(
                                trunkr_ui::link(div().id("end-changes"), t)
                                    .child("Show changes")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_changes(turn, None, window, cx)
                                    })),
                            )
                        }),
                )
            })
            .into_any_element()
    }

    /// `text` stands quoted in the message field, for the user to answer to.
    pub(super) fn quote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.quote_and(text, 12, "", window, cx);
    }

    /// The first `most` lines of it, with `words` as what the user says to it; it waits for them to
    /// send it.
    pub(super) fn quote_and(
        &mut self,
        text: &str,
        most: usize,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = trunkr_chat::page::without(text);
        let mut lines: Vec<String> = text.trim().lines().map(|l| format!("> {l}")).collect();
        // The whole of a long answer is above already.
        if lines.len() > most {
            lines.truncate(most);
            // A heading says nothing without what stands below it.
            let ends = |line: &String| line == "> " || line.starts_with("> #");
            while lines.len() > 1 && lines.last().is_some_and(ends) {
                lines.pop();
            }
            lines.push("> \u{2026}".into());
        }
        lines.extend([String::new(), words.to_owned()]);
        self.insert(&lines.join("\n"), cx);
        window.focus(&gpui::Focusable::focus_handle(self, cx), cx);
    }

    pub(super) fn toggle_pin(&mut self, id: u64, cx: &mut Context<Self>) {
        let folder = crate::config::data_dir(cx);
        let chat = self.talk.chat();
        self.pins.follow(chat.session.as_deref(), folder.as_deref());
        self.pins.toggle(chat, id);
        cx.notify();
    }

    /// `New since 14:44`, and what of it changed files or waits.
    pub(super) fn render_since(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some((entry, from)) = self.away.since else { return div().into_any_element() };
        let chat = self.chat();
        let mut files = Vec::new();
        let new = chat.thread.entries().iter().filter(|e| e.id > entry);
        new.for_each(|e| trunkr_chat::trail::add(e, &mut files));
        let (added, removed) = files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let at = when::short(from, epoch_now_ms()).unwrap_or_default();
        let asks = chat.asks.len();
        div()
            .debug_selector(|| "chat-since".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(div().flex_none().w(px(18.0)).h(px(super::marks::THICK)).bg(hsla(t.accent)))
            .child(div().flex_none().text_color(hsla(t.text)).child(format!("New since {at}")))
            .when(!files.is_empty(), |d| {
                d.child(div().flex_none().child(match files.len() {
                    1 => "1 file".to_owned(),
                    n => format!("{n} files"),
                }))
                .child(counts(added, removed, t))
            })
            .child(div().flex_1().h(px(1.0)).bg(hsla(t.border)))
            .when(asks > 0, |d| {
                d.child(
                    div()
                        .id("since-asks")
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                        .bg(hsla(t.bg_active))
                        .text_color(hsla(t.warning.readable_on(t.bg_active)))
                        .cursor_pointer()
                        .child(if asks == 1 {
                            "1 question".into()
                        } else {
                            format!("{asks} questions")
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.glide_to_end(cx))),
                )
            })
            .into_any_element()
    }

    /// Puts the lines into `rows` that depend on the clock: the first day where it is not today,
    /// and where the user stopped looking.
    pub(super) fn with_marks(&self, rows: &mut Vec<Row>) {
        if self.place.is_some() {
            return;
        }
        let first = self.chat().thread.entries().iter().find_map(|e| Some((e.id, e.at?)));
        if let Some((id, at)) = first
            && (rows.iter().any(|r| matches!(r, Row::Day(_)))
                || !when::same_day(at, epoch_now_ms()))
        {
            rows.insert(usize::from(rows.first() == Some(&Row::Cut)), Row::Day(id));
        }
        if let Some((entry, _)) = self.away.since {
            let last = |row: &Row| match row {
                Row::User(id) | Row::Text(id) | Row::Notice(id) | Row::Compacted(id) => *id,
                Row::Step { id, .. } | Row::Day(id) | Row::Back(id) => *id,
                Row::Run { last, .. } => *last,
                _ => 0,
            };
            if let Some(i) = rows.iter().position(|r| last(r) > entry) {
                // Under the bar of the turn, not between the two.
                rows.insert(i, Row::Since(entry));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN something came while the chat was out of sight for two minutes THEN a line says since
    /// when; what is seen as it comes, or soon after, leaves none.
    #[test]
    fn a_line_stands_where_the_user_stopped_looking() {
        let mut away = Away::default();
        away.changed(0);
        assert!(!away.looked(Some(4), 900_000), "it is all new");
        away.changed(1_000_000);
        assert!(!away.looked(Some(9), 1_000_010), "seen as it came, however long nothing did");
        away.changed(2_000_000);
        away.changed(2_100_000);
        assert!(away.looked(Some(12), 2_000_000 + LEFT));
        assert_eq!(away.since, Some((9, 2_000_000)));
    }
}
