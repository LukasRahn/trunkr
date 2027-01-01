//! What the agent asks, as a card over the message field: may it do this, which of these, is the
//! plan good. A permission is answered by the mouse alone: its buttons take no key, a press counts
//! only once the card has stood there for a moment with the window in front, and a yes only once
//! all of what it allows was on screen.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Entity, FontWeight, HitboxBehavior,
    InteractiveElement, IntoElement, ParentElement, Pixels, Point, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, canvas, div, px,
};
use trunkr_chat::model::{
    Answer, Ask, AskKind, Chat, Choice, FileChange, Kind, Question, ToolKind,
};
use trunkr_chat::text;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::seen_text::SeenText;
use trunkr_ui::{
    Button, ButtonVariant, GUARD, ScrollArea, Size, TextField, TextFieldEvent, TextFieldOptions,
    Tip, flash_refused, hsla, mono_font,
};

use super::reach::{self, Beyond};
use super::rich::Paper;
use super::{ChatView, entry};
use crate::icons;

/// The most of a card's text that shows at once; the rest scrolls.
const TEXT_H: f32 = 220.0;
const PLAN_H: f32 = 380.0;
const TOO_LONG: &str = "Too long to show here. Say no, or open it as a terminal";
const LOOKING: &str = "Still looking where it goes";
/// A disk that takes longer says nothing, and the card says so.
const PATIENCE: Duration = Duration::from_secs(3);
const NO_LOOK: &str = "Could not look where this leads";

pub(super) struct AskState {
    number: Option<u64>,
    /// Since when the card stands there, uncovered, with the window in front.
    since: Rc<Cell<Instant>>,
    /// Something lay over it, or the window was not in front, when it was drawn last.
    blocked: Rc<Cell<bool>>,
    seen: Rc<RefCell<SeenText>>,
    scroll: ScrollHandle,
    /// The question that shows, and what is picked in each.
    page: usize,
    picks: Vec<Vec<usize>>,
    /// The user's own words: one field for each question, one for a no.
    fields: Vec<Entity<TextField>>,
    /// It shows on Home, not in the chat.
    elsewhere: bool,
    /// Where it stood there in the last frame.
    at: Rc<Cell<Point<Pixels>>>,
    /// What the disk says of the files it is about, a line each; `None`: not yet.
    beyond: Option<Vec<String>>,
    looks: Vec<Task<()>>,
}

impl Default for AskState {
    fn default() -> AskState {
        AskState {
            number: None,
            since: Rc::new(Cell::new(Instant::now())),
            blocked: Rc::default(),
            seen: Rc::default(),
            scroll: ScrollHandle::new(),
            page: 0,
            picks: Vec::new(),
            fields: Vec::new(),
            elsewhere: false,
            at: Rc::default(),
            beyond: None,
            looks: Vec::new(),
        }
    }
}

impl AskState {
    /// The card waits again: a press now may be meant for what was there before.
    pub(super) fn again(&self) {
        self.since.set(Instant::now());
    }

    /// Follows the first open question of `chat`. Whether that is another one now.
    pub(super) fn follow(&mut self, chat: &Chat) -> bool {
        let first = chat.asks.first();
        if first.map(|a| a.number) == self.number {
            return false;
        }
        *self = AskState { number: first.map(|a| a.number), ..AskState::default() };
        if let Some(Ask { kind: AskKind::Questions(all), .. }) = first {
            self.picks = vec![Vec::new(); all.len()];
        }
        true
    }

    /// Whether a press on the card is meant for it.
    fn meant(&self, window: &Window) -> bool {
        !self.blocked.get() && self.since.get().elapsed() >= GUARD && in_front(window)
    }
}

impl ChatView {
    /// What its agent asks, in a few words, while it does.
    pub(crate) fn asks_what(&self) -> Option<String> {
        let words = match &self.chat().asks.first()?.kind {
            AskKind::Permission { title, .. } => title.clone(),
            AskKind::Questions(all) => all.first()?.text.clone(),
            AskKind::Plan { .. } => "Is this plan good?".into(),
            AskKind::SignIn { .. } => "It wants you to sign in".into(),
        };
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        (!words.is_empty()).then(|| trunkr_chat::claude::visible(&words))
    }

    /// Whether [`Self::ask_elsewhere`] has something to show. A plan the chat has as its last message
    /// is to be read there: no yes to it stands anywhere else.
    pub(crate) fn can_ask_elsewhere(&self) -> bool {
        let plan_above =
            |ask: &Ask| matches!(&ask.kind, AskKind::Plan { text, .. } if text.is_empty());
        self.chat().asks.first().is_some_and(|ask| !plan_above(ask))
    }

    /// Its question with the answers to it, for a place outside the chat while that does not show:
    /// the same card with the same guards. An answer there leaves the keyboard where it is.
    pub(crate) fn ask_elsewhere(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.can_ask_elsewhere() {
            return None;
        }
        self.ask.elsewhere = true;
        self.render_ask(cx)
    }

    /// Its question in the chat itself.
    pub(super) fn ask_here(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.ask.elsewhere = false;
        self.render_ask(cx)
    }

    /// Its agent asks `kind`.
    #[cfg(test)]
    pub(crate) fn asks_in_a_test(&mut self, kind: AskKind, cx: &mut Context<Self>) {
        use trunkr_chat::engine::{Engine, Starting};
        let mut gate = Starting::over(self.chat().clone());
        gate.chat_mut().asks = vec![Ask { number: 90, task: None, kind }];
        self.talk.stand_in(Box::new(gate));
        self.changed(cx);
    }

    /// Looks where the files lead that its question is about, and what stands there: no yes before
    /// the card says so.
    pub(super) fn look_beyond(&mut self, cx: &mut Context<Self>) {
        let names = match self.chat().asks.first().map(|ask| &ask.kind) {
            Some(AskKind::Permission { changes, .. }) => reach::names(changes),
            _ => Vec::new(),
        };
        if names.is_empty() {
            self.ask.beyond = Some(Vec::new());
            return;
        }
        let cwd = self.cwd();
        let look = cx.background_spawn(async move { reach::look(&cwd, &names) });
        let looks = cx.spawn(async move |this, cx| {
            let found = look.await;
            let _ = this.update(cx, |this, cx| {
                let lines = found.iter().map(|it| this.says(it)).collect();
                this.looked_beyond(lines, cx);
            });
        });
        let late = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.ask.beyond.is_none() {
                    this.looked_beyond(vec![NO_LOOK.to_owned()], cx);
                }
            });
        });
        self.ask.looks = vec![looks, late];
    }

    fn looked_beyond(&mut self, lines: Vec<String>, cx: &mut Context<Self>) {
        if !lines.is_empty() {
            // The card is another one now: what was read of it before was not all.
            *self.ask.seen.borrow_mut() = SeenText::default();
            self.ask.again();
        }
        self.ask.beyond = Some(lines);
        cx.notify();
    }

    fn says(&self, it: &Beyond) -> String {
        match it {
            Beyond::Leads { name, to: Some(to) } => format!("{} leads to {to}", self.short(name)),
            Beyond::Leads { name, to: None } => {
                format!("{} is a link to another place", self.short(name))
            }
            Beyond::Replaces(name) => format!("Replaces what is in {} now", self.short(name)),
        }
    }

    /// Whether an answer now is one given outside the chat.
    pub(super) fn answers_elsewhere(&self) -> bool {
        self.ask.elsewhere
    }

    fn render_ask(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.chat().asks.first()?.clone();
        let waiting = self.chat().asks.len();
        let fields = match &ask.kind {
            AskKind::Questions(all) => all.len(),
            _ => 1,
        };
        while self.ask.fields.len() < fields {
            let words = match ask.kind {
                AskKind::Questions(_) => "Or in your own words",
                AskKind::Plan { .. } => "What should change",
                _ => "What to do instead",
            };
            let field = cx.new(|cx| {
                TextField::new(
                    TextFieldOptions { placeholder: words.into(), ..Default::default() },
                    cx,
                )
            });
            let page = self.ask.fields.len();
            cx.subscribe(&field, move |this, field, _: &TextFieldEvent, cx| {
                this.words_come(page, &field, cx)
            })
            .detach();
            self.ask.fields.push(field);
        }
        // The base theme's colours and font: a theme file cannot hide what is asked.
        let t = crate::theme::asking_chrome(cx);
        self.ask.fields.iter().for_each(|f| f.update(cx, |f, cx| f.set_chrome(t, cx)));
        let from = ask
            .task
            .as_deref()
            .and_then(|id| self.chat().task(id))
            .map(|task| (task.id.clone(), task.title.clone()));
        let body = match &ask.kind {
            AskKind::Permission { kind, title, what, reason, changes, choices, words } => self
                .render_permission(
                    ask.number,
                    (*kind, title, what),
                    reason.as_deref(),
                    changes,
                    choices,
                    *words,
                    &t,
                    cx,
                ),
            AskKind::Questions(all) => self.render_questions(ask.number, all, &t, cx),
            AskKind::Plan { text, choices } => self.render_plan(ask.number, text, choices, &t, cx),
            AskKind::SignIn { choices } => self.render_sign_in(ask.number, choices, &t, cx),
        };
        let (since, blocked) = (self.ask.since.clone(), self.ask.blocked.clone());
        let elsewhere = self.ask.elsewhere;
        let at = self.ask.at.clone();
        // Under a menu or a dialog, and behind another window, the time does not run.
        let sight = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                // It was not in the last frame: a press now may be meant for what was there.
                let new = window.with_global_id("ask-sight".into(), |id, window| {
                    window.with_element_state(id, |was: Option<()>, _| (was.is_none(), ()))
                });
                let now = window.is_covered(&hitbox) || !in_front(window);
                // Where other things stand over it, it moves as they come and go.
                let was = at.replace(hitbox.bounds.origin);
                let moved = elsewhere && !new && was != hitbox.bounds.origin;
                if blocked.replace(now) || now || new || moved {
                    since.set(Instant::now());
                }
            },
        );
        let head = (from.is_some() || waiting > 1).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .mb(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .children(from.map(|(id, title)| {
                    div()
                        .id("ask-from")
                        .flex()
                        .min_w(px(0.0))
                        .items_center()
                        .gap(px(6.0))
                        .when(!elsewhere, |d| {
                            let go = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                this.go_to(Some(id.clone()), cx)
                            });
                            d.cursor_pointer().hover(|s| s.text_color(hsla(t.text))).on_click(go)
                        })
                        .child(icons::icon(icons::AGENT, 13.0).text_color(hsla(t.text_dim)))
                        .child(trunkr_ui::cut_text("ask-from-title", title))
                }))
                .child(div().flex_1())
                .when(waiting > 1, |d| {
                    d.child(div().flex_none().child(format!("1 of {waiting} questions")))
                })
        });
        let card = div()
            .id(("ask", ask.number))
            .debug_selector(|| "chat-ask".into())
            .relative()
            .w_full()
            .p(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .border_1()
            .border_color(hsla(t.warning))
            .bg(hsla(t.bg_elev))
            .text_color(hsla(t.text))
            .text_size(px(tokens::UI_FONT_SM))
            .occlude()
            .children(head)
            .child(body)
            // Last, so that nothing of the card itself lies over it.
            .child(sight.absolute().inset_0());
        Some(trunkr_ui::plain_font(card).into_any_element())
    }

    fn card_paper<'a>(&self, t: &'a ChromeTheme, cx: &mut Context<Self>) -> Paper<'a> {
        Paper {
            t,
            size: tokens::UI_FONT_SM,
            view: cx.weak_entity(),
            texts: Rc::default(),
            row: (u8::MAX, 0),
            index: usize::MAX,
            span: None,
            find: None,
            part: Cell::new(0),
            whole: true,
            pictures: HashMap::new(),
            stills: HashMap::new(),
            room: 600.0,
            about: None,
            of_file: false,
            moved: None,
            stretch: None,
        }
    }

    /// Lies behind all that a yes allows: that counts as read once all of it was in view.
    fn probe(&self) -> impl IntoElement + use<> {
        let seen = self.ask.seen.clone();
        let probe = canvas(
            move |area, window, _| {
                let shown = window.content_mask().bounds.intersect(&area);
                let top = f32::from(shown.top() - area.top());
                let bottom = top + f32::from(shown.size.height);
                if seen.borrow_mut().saw(top, bottom, f32::from(area.size.height)) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        probe.absolute().top_0().left_0().size_full()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_permission(
        &self,
        number: u64,
        (kind, title, what): (ToolKind, &str, &str),
        reason: Option<&str>,
        changes: &[FileChange],
        choices: &[Choice],
        words: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lasting = choices.iter().filter(|c| c.allows).filter_map(|c| {
            match c.about.as_deref() {
                Some(about) => Some(format!("\u{201c}{}\u{201d}: {about}", c.label)),
                // Too long for its button.
                None => (c.label.chars().count() > 32).then(|| c.label.clone()),
            }
        });
        let lasting: Vec<String> = lasting.collect();
        let paper = self.card_paper(t, cx);
        // All that a yes allows, in one box: it counts as read once all of it was in view.
        let all = div()
            .relative()
            .w_full()
            .child(self.probe())
            .when(!what.is_empty(), |d| {
                d.child(div().font_family(mono_font()).child(plain_lines(what)))
            })
            .children(
                self.ask.beyond.iter().flatten().map(|line| {
                    div().mt(px(6.0)).text_color(hsla(t.warning)).child(plain_lines(line))
                }),
            )
            .when_some(reason, |d, why| {
                d.child(div().mt(px(6.0)).text_color(hsla(t.text_dim)).child(plain_lines(why)))
            })
            .children(lasting.into_iter().map(|line| {
                div().mt(px(6.0)).text_color(hsla(t.text_dim)).child(plain_lines(&line))
            }))
            .children(changes.iter().enumerate().map(|(i, change)| {
                div()
                    .mt(px(tokens::SPACE_SM))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .border_1()
                    .border_color(hsla(t.border))
                    .child(
                        div()
                            .flex()
                            .gap(px(tokens::SPACE_SM))
                            .px(px(10.0))
                            .py(px(4.0))
                            .text_size(px(tokens::UI_FONT_XS))
                            .child(trunkr_ui::cut_text(
                                ("ask-file", i),
                                entry::way(change, |path| self.short(path)),
                            ))
                            .child(entry::counts(change.added, change.removed, t)),
                    )
                    .when(!change.lines.is_empty(), |d| d.child(paper.diff(change, usize::MAX, cx)))
            }));
        let yes = match changes.iter().any(|c| c.cut) {
            true => Err(TOO_LONG),
            false => self.read(),
        };
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .mb(px(tokens::SPACE_SM))
                    .child(icons::icon(entry::tool_icon(kind), 15.0).text_color(hsla(t.warning)))
                    .child(
                        trunkr_ui::cut_text("ask-title", title.to_owned())
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                div()
                    .max_h(px(if changes.is_empty() { TEXT_H } else { PLAN_H }))
                    .flex()
                    .p(px(10.0))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .bg(hsla(t.bg))
                    .child(
                        ScrollArea::new("ask-text", &self.ask.scroll).chrome(*t).fit().child(all),
                    ),
            )
            .when(words, |d| {
                d.children(
                    self.ask
                        .fields
                        .first()
                        .map(|field| div().mt(px(tokens::SPACE_SM)).child(field.clone())),
                )
            })
            .child(self.render_choices(number, choices, yes, t, cx))
            .into_any_element()
    }

    /// Whether a yes may be pressed by now, or why not.
    fn read(&self) -> Result<(), &'static str> {
        let here = match self.chat().asks.first().map(|ask| &ask.kind) {
            Some(AskKind::SignIn { .. }) => false,
            // The plan is the message right above.
            Some(AskKind::Plan { text, .. }) => !text.is_empty(),
            _ => true,
        };
        if !here {
            return Ok(());
        }
        if self.ask.beyond.is_none() {
            return Err(LOOKING);
        }
        self.ask.seen.borrow().whole().then_some(()).ok_or("Read it to the end first")
    }

    /// The buttons of a permission: plain boxes, so no key and no focus ever presses one.
    fn render_choices(
        &self,
        number: u64,
        choices: &[Choice],
        yes: Result<(), &'static str>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let first = choices.iter().position(|c| c.allows);
        div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .mt(px(tokens::SPACE_MD))
            .children(choices.iter().enumerate().map(|(i, choice)| {
                let main = Some(i) == first;
                let not = yes.err().filter(|_| choice.allows);
                let (id, allows) = (choice.id.clone(), choice.allows);
                let (bg, fg) = match main {
                    true => (t.accent, t.accent_contrast),
                    false => (t.bg_active, t.text),
                };
                let button = div()
                    .id(("ask-choice", i))
                    .debug_selector(move || format!("chat-choice-{i}"))
                    .flex()
                    .items_center()
                    .h(px(tokens::CTL_H_SM))
                    .max_w(px(320.0))
                    .px(px(14.0))
                    .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS_SM))
                    .bg(hsla(bg))
                    .text_color(hsla(fg))
                    .cursor_pointer()
                    .map(|d| match not {
                        Some(_) => d.opacity(0.45),
                        None => d.hover(|s| s.opacity(0.88)),
                    })
                    .child(trunkr_ui::cut_text(("ask-label", i), choice.label.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Err(why) = yes.and_then(|_| this.read())
                            && allows
                        {
                            return flash_refused(window, cx, why);
                        }
                        this.choose(number, id.clone(), window, cx);
                    }));
                match not {
                    None => button.into_any_element(),
                    Some(why) => Tip::new(("ask-tip", i), why, button).into_any_element(),
                }
            }))
            .into_any_element()
    }

    fn choose(&mut self, number: u64, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ask.meant(window) || self.ask.number != Some(number) {
            return;
        }
        let words = self.ask.fields.first().map(|f| f.read(cx).text(cx).trim().to_owned());
        let words = words.unwrap_or_default();
        self.answer(number, Answer::Choice { id, words }, window, cx);
    }

    fn render_plan(
        &self,
        number: u64,
        plan: &str,
        choices: &[Choice],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let paper = self.card_paper(t, cx);
        let blocks = text::parse(&plain_lines(plan));
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .mb(px(tokens::SPACE_SM))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Its plan"))
                    // The words above may be scrolled away.
                    .when(plan.is_empty(), |d| {
                        d.child(
                            Button::new("ask-show-plan", "Show it")
                                .variant(ButtonVariant::Text)
                                .chrome(*t)
                                .on_press(cx.listener(|this, _, _, cx| this.show_plan(cx))),
                        )
                    }),
            )
            // Without one, the plan is the message right above.
            .children((!plan.is_empty()).then(|| {
                div()
                    .max_h(px(PLAN_H))
                    .flex()
                    .p(px(tokens::SPACE_MD))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .bg(hsla(t.bg))
                    .child(
                        ScrollArea::new("ask-plan", &self.ask.scroll).chrome(*t).fit().child(
                            div()
                                .relative()
                                .w_full()
                                .child(self.probe())
                                .child(paper.blocks(&blocks, cx)),
                        ),
                    )
            }))
            .children(
                self.ask.fields.first().map(|f| div().mt(px(tokens::SPACE_SM)).child(f.clone())),
            )
            .child(self.render_choices(
                number,
                choices,
                if plan.is_empty() { Ok(()) } else { self.read() },
                t,
                cx,
            ))
            .into_any_element()
    }

    /// Its last words, where a plan without a text of its own stands.
    fn show_plan(&mut self, cx: &mut Context<Self>) {
        if self.place.is_some() {
            self.go_to(None, cx);
        }
        let mut all = self.chat().thread.entries().iter().rev();
        let last = all.find(|e| matches!(e.kind, Kind::Text { .. })).map(|e| e.id);
        if last.and_then(|id| self.reveal(id)).is_some() {
            cx.notify();
        }
    }

    fn render_sign_in(
        &self,
        number: u64,
        choices: &[Choice],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("It wants you to sign in"))
            .child(self.render_choices(number, choices, Ok(()), t, cx))
            .into_any_element()
    }

    fn render_questions(
        &self,
        number: u64,
        all: &[Question],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = self.ask.page.min(all.len().saturating_sub(1));
        let Some(q) = all.get(page) else { return div().into_any_element() };
        let picked = self.ask.picks.get(page).cloned().unwrap_or_default();
        let last = page + 1 == all.len();
        // One question with one answer needs no second press.
        let at_once = all.len() == 1 && !q.multi;
        let multi = q.multi;
        let options = q.options.iter().enumerate().map(|(i, (label, about))| {
            let on = picked.contains(&i);
            div()
                .id(("ask-option", i))
                .debug_selector(move || format!("chat-option-{i}"))
                .flex()
                .gap(px(10.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .border_1()
                .border_color(hsla(if on { t.accent } else { t.border }))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.bg_active)))
                .when(multi, |d| {
                    let state = match on {
                        true => trunkr_ui::BoxState::Yes,
                        false => trunkr_ui::BoxState::No,
                    };
                    d.child(trunkr_ui::tick_box(state, t))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(div().font_weight(FontWeight::MEDIUM).child(plain_lines(label)))
                        .when(!about.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(tokens::UI_FONT_XS))
                                    .text_color(hsla(t.text_dim))
                                    .child(plain_lines(about)),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick_option(number, page, i, multi, at_once, window, cx)
                }))
        });
        let options: Vec<_> = options.collect();
        let head = match all.len() {
            1 => q.header.clone(),
            n if q.header.is_empty() => format!("{} of {n}", page + 1),
            n => format!("{} \u{b7} {} of {n}", q.header, page + 1),
        };
        let go = if last { "Send" } else { "Next" };
        div()
            .when(!head.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_dim))
                        .child(SharedString::from(head)),
                )
            })
            .child(
                div()
                    .mb(px(tokens::SPACE_SM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(plain_lines(&q.text)),
            )
            .child(
                div().max_h(px(PLAN_H)).flex().child(
                    ScrollArea::new(("ask-options", page), &self.ask.scroll)
                        .chrome(*t)
                        .fit()
                        .child(div().flex().flex_col().gap(px(6.0)).children(options)),
                ),
            )
            .children(self.ask.fields.get(page).map(|f| {
                div()
                    .debug_selector(|| "chat-own-words".into())
                    .mt(px(tokens::SPACE_SM))
                    .child(f.clone())
            }))
            .child(
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .mt(px(tokens::SPACE_MD))
                    .child(
                        Button::new("ask-send", go)
                            .variant(ButtonVariant::Primary)
                            .size(Size::Compact)
                            .chrome(*t)
                            .on_press(cx.listener(move |this, _, window, cx| {
                                this.next_question(number, window, cx)
                            })),
                    )
                    .when(page > 0, |d| {
                        d.child(
                            Button::new("ask-back", "Back")
                                .size(Size::Compact)
                                .chrome(*t)
                                .on_press(cx.listener(move |this, _, _, cx| {
                                    this.ask.page = page - 1;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("ask-skip", "Skip")
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Compact)
                            .chrome(*t)
                            .on_press(cx.listener(move |this, _, window, cx| {
                                if this.ask.meant(window) {
                                    this.answer(number, Answer::Dismiss, window, cx);
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Words of the user's own in the field of question `page` stand for the option picked before,
    /// where there is one answer only.
    fn words_come(&mut self, page: usize, field: &Entity<TextField>, cx: &mut Context<Self>) {
        let Some(Ask { kind: AskKind::Questions(all), .. }) = self.chat().asks.first() else {
            return;
        };
        let one = all.get(page).is_some_and(|q| !q.multi);
        // The field of a question that is gone may still have something to say.
        let here = self.ask.fields.get(page) == Some(field);
        if one && here && !field.read(cx).text(cx).trim().is_empty() {
            self.ask.picks.get_mut(page).into_iter().for_each(Vec::clear);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pick_option(
        &mut self,
        number: u64,
        page: usize,
        option: usize,
        multi: bool,
        at_once: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ask.meant(window) || self.ask.number != Some(number) {
            return;
        }
        let Some(picks) = self.ask.picks.get_mut(page) else { return };
        match picks.iter().position(|p| *p == option) {
            Some(at) if multi => drop(picks.remove(at)),
            _ if multi => picks.push(option),
            _ => *picks = vec![option],
        }
        if !multi && let Some(field) = self.ask.fields.get(page).cloned() {
            // There is one answer: the last one given.
            field.update(cx, |field, cx| field.set_text("", cx));
        }
        cx.notify();
        if at_once {
            self.next_question(number, window, cx);
        }
    }

    fn next_question(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ask.meant(window) || self.ask.number != Some(number) {
            return;
        }
        let Some(Ask { kind: AskKind::Questions(all), .. }) = self.chat().asks.first() else {
            return;
        };
        if self.ask.page + 1 < all.len() {
            self.ask.page += 1;
            self.ask.again();
            return cx.notify();
        }
        let answers = all.iter().enumerate().map(|(i, q)| {
            let own = self.ask.fields.get(i).map(|f| f.read(cx).text(cx).trim().to_owned());
            let own = own.filter(|words| !words.is_empty());
            let mut picks = self.ask.picks.get(i).cloned().unwrap_or_default();
            picks.sort_unstable();
            let labels = picks.iter().filter_map(|p| q.options.get(*p).map(|o| o.0.clone()));
            match (own, q.multi) {
                (Some(words), false) => vec![words],
                (own, _) => labels.chain(own).collect(),
            }
        });
        let answers: Vec<Vec<String>> = answers.collect();
        if answers.iter().all(Vec::is_empty) {
            return flash_refused(window, cx, "Pick an answer, or skip");
        }
        self.answer(number, Answer::Questions(answers), window, cx);
    }
}

/// `text` as it is, with what would hide in it made visible.
fn plain_lines(text: &str) -> SharedString {
    trunkr_chat::claude::visible(text).into()
}

fn in_front(window: &Window) -> bool {
    window.is_window_active() && crate::global_key::app_in_front() || crate::script::plays()
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};
    use serde_json::{Value, json};
    use trunkr_chat::model::Kind;

    use super::super::standing::{Standing, chat};
    use super::*;

    fn asks(name: &str, input: Value) -> Value {
        json!({"type": "control_request", "request_id": "r1",
            "request": {"subtype": "can_use_tool", "tool_name": name, "input": input}})
    }

    fn press(chat: &mut Standing, what: &'static str) {
        // It counts once the card was in sight for a moment.
        chat.with(|_, window, _| window.activate_window());
        chat.with(|_, window, _| window.refresh());
        std::thread::sleep(GUARD);
        chat.with(|_, window, _| window.refresh());
        let at = chat.cx.debug_bounds(what).expect(what).center();
        chat.cx.simulate_click(at, Modifiers::none());
        chat.cx.run_until_parked();
    }

    /// WHEN an agent wants to write a file THEN there is no yes before the disk was asked what stands
    /// there, and the card says it.
    #[gpui::test]
    fn a_file_in_the_way_is_told_before_a_yes(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        std::fs::write(chat.folder.path().join("a.txt"), "kept").unwrap();
        let line = asks("Write", json!({"file_path": "a.txt", "content": "new"})).to_string();
        let view = chat.view.clone();
        chat.cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.talk.receive(&line, trunkr_core::clock::epoch_now_ms());
                view.changed(cx);
                assert_eq!(view.read(), Err(LOOKING));
            })
        });
        chat.cx.run_until_parked();
        chat.with(|view, _, _| {
            assert_eq!(view.ask.beyond.as_deref().unwrap(), ["Replaces what is in a.txt now"]);
        });
        press(&mut chat, "chat-choice-0");
        chat.with(|view, _, _| assert!(view.chat().asks.is_empty(), "the yes does not count"));
    }

    /// WHEN a card has nothing to read, as a sign-in and a plan that is the message above it, THEN its
    /// yes counts at once.
    #[gpui::test]
    fn a_card_without_a_text_takes_a_yes(cx: &mut TestAppContext) {
        let choices =
            || vec![Choice { id: "go".into(), label: "Go on".into(), about: None, allows: true }];
        for ask in [
            AskKind::SignIn { choices: choices() },
            AskKind::Plan { text: String::new(), choices: choices() },
        ] {
            let mut chat = chat(cx);
            chat.with(|view, _, cx| view.asks_in_a_test(ask, cx));
            press(&mut chat, "chat-choice-0");
            chat.with(|view, _, _| assert!(view.chat().asks.is_empty(), "the yes does not count"));
        }
        let mut chat = chat(cx);
        let long = "- one more step\n".repeat(200);
        let plan = AskKind::Plan { text: long, choices: choices() };
        chat.with(|view, _, cx| view.asks_in_a_test(plan, cx));
        press(&mut chat, "chat-choice-0");
        chat.with(|view, _, _| assert!(!view.chat().asks.is_empty(), "agreed to unread"));
    }

    /// WHEN a question has one answer THEN the last one given counts: an option clicked after words
    /// were typed, and words typed after an option was clicked.
    #[gpui::test]
    fn the_last_answer_given_counts(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let options = json!([{"label": "Blue", "description": ""},
            {"label": "Red", "description": ""}]);
        let question = |n: &str| {
            json!({"question": format!("Which {n}?"), "header": n, "multiSelect": false,
                "options": options})
        };
        let ask = asks("AskUserQuestion", json!({"questions": [question("A"), question("B")]}));
        chat.hears(&ask);
        let typed = |chat: &mut Standing, words: &str| {
            press(chat, "chat-own-words");
            chat.cx.simulate_input(words);
        };
        typed(&mut chat, "Green");
        press(&mut chat, "chat-option-1");
        chat.with(|view, _, cx| {
            assert_eq!(view.ask.fields[0].read(cx).text(cx).as_ref(), "", "the words stand there");
            assert_eq!(view.ask.picks[0], [1]);
            view.ask.page = 1;
            cx.notify();
        });
        press(&mut chat, "chat-option-0");
        typed(&mut chat, "Grey");
        chat.with(|view, window, cx| {
            assert!(view.ask.picks[1].is_empty(), "the click still stands");
            let number = view.ask.number.unwrap();
            view.next_question(number, window, cx);
        });
        let said = chat.with(|view, _, _| {
            let last = view.chat().thread.entries().last().cloned();
            last.map(|e| e.kind)
        });
        let Some(Kind::Notice { text, .. }) = said else { panic!("{said:?}") };
        assert_eq!(text, "A: Red \u{b7} B: Grey");
    }
}
