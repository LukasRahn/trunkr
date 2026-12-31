//! The end of a failed check's log, as a document over the panes: read step by step, copied, or handed
//! to an agent. It is asked for once, and its text is only ever shown.

use std::ops::Range;

use trunkr_core::find_text;
use trunkr_git::checks::failures;

use super::*;
use crate::finder::{self, Finder, Finds};
use crate::found::FoundLook;

actions!(git_log, [CloseLog, LineUp, LineDown, PageUp, PageDown, ToStart, ToEnd]);

const LOG: &str = "GitLog";

pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(LOG);
    vec![
        KeyBinding::new("escape", CloseLog, c),
        KeyBinding::new("up", LineUp, c),
        KeyBinding::new("down", LineDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("home", ToStart, c),
        KeyBinding::new("end", ToEnd, c),
    ]
}

/// The height of a line.
const LINE: f32 = 18.0;
/// Below this width the head leaves out what the keyboard does too, and what the list beside it says.
const ROOM_FOR_ALL: f32 = 520.0;

/// What the document asks of the panel.
pub(in crate::git_panel) enum LogOut {
    Close,
    /// The jobs that failed in the check's run, once more.
    Again(Box<PullRequest>, Job),
    /// Which agent is meant? It gets [`LogDoc::told`].
    Agent,
}

/// The check it is of.
struct Subject {
    /// Whose gh knows it.
    disk: Disk,
    pull: PullRequest,
    check: Check,
    job: Job,
}

/// A log, ready to be drawn.
struct Read {
    log: Log,
    /// The text of each step.
    steps: Vec<(SharedString, Entity<ReadText>)>,
}

pub(in crate::git_panel) struct LogDoc {
    /// Knows the agents of the checkout.
    panel: WeakEntity<GitPanel>,
    focus: FocusHandle,
    subject: Option<Subject>,
    read: Option<Read>,
    failed: Option<String>,
    /// Counts the logs shown: an answer about an earlier one is dropped.
    epoch: u64,
    watch: Watch,
    /// "Reading…" is said by now.
    slow: bool,
    scroll: ScrollHandle,
    /// Where it stood when it was drawn last: what is known of the lines' places is from then.
    drawn: Pixels,
    finder: Option<Finder>,
    /// What is looked for, by its step and its place in that.
    hits: Vec<(usize, Range<usize>)>,
    /// The one that is marked.
    hit: Option<usize>,
    /// How many frames it still starts at its end, where the reason is: its lines wrap to the width
    /// of the first one.
    to_end: u8,
    head_at: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<LogOut> for LogDoc {}

impl LogDoc {
    pub(in crate::git_panel) fn new(panel: WeakEntity<GitPanel>, cx: &mut Context<Self>) -> Self {
        LogDoc {
            panel,
            focus: cx.focus_handle(),
            subject: None,
            read: None,
            failed: None,
            epoch: 0,
            watch: Watch::default(),
            slow: false,
            scroll: ScrollHandle::new(),
            drawn: px(0.0),
            finder: None,
            hits: Vec::new(),
            hit: None,
            to_end: 0,
            head_at: Rc::default(),
        }
    }

    pub(in crate::git_panel) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Shows the log of `check`, as the gh of `disk` gets it, and says what its tab does.
    pub(in crate::git_panel) fn open(
        &mut self,
        disk: Disk,
        pull: PullRequest,
        check: Check,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let job = check.job?;
        let name = visible_name(&check.name);
        let named = (name.clone(), format!("{name} \u{b7} log of #{}", pull.number));
        let same = |it: &Subject| it.job == job && it.pull.repository == pull.repository;
        if self.subject.as_ref().is_some_and(same) && self.failed.is_none() {
            return Some(named);
        }
        self.forget();
        self.scroll = ScrollHandle::new();
        self.subject = Some(Subject { disk, pull, check, job });
        self.look(cx);
        Some(named)
    }

    pub(in crate::git_panel) fn close(&mut self, cx: &mut Context<Self>) {
        self.forget();
        self.subject = None;
        cx.notify();
    }

    fn forget(&mut self) {
        self.epoch += 1;
        self.watch.cancel();
        (self.read, self.failed, self.slow) = (None, None, false);
        (self.finder, self.hit) = (None, None);
        self.hits.clear();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(subject) = &self.subject else { return };
        self.watch = Watch::default();
        let (gh, watch, epoch) = (gh_on(&subject.disk, cx), self.watch.clone(), self.epoch);
        let (repository, job) = (subject.pull.repository.clone(), subject.job);
        let log = cx.background_executor().spawn(async move { gh.log(&repository, job, &watch) });
        cx.spawn(async move |this, cx| {
            let log = log.await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                match log {
                    Ok(log) if log.is_empty() => this.failed = Some("The log is empty".into()),
                    Ok(log) => {
                        let step = |step: &trunkr_git::checks::Step| {
                            let text = step.lines.join("\n");
                            let text = cx.new(|cx| ReadText::new(&text, cx));
                            (SharedString::from(step.name.clone()), text)
                        };
                        let steps = log.steps.iter().map(step).collect();
                        this.read = Some(Read { log, steps });
                        this.to_end = 3;
                    }
                    Err(why) => this.failed = Some(why.line()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// What an agent is told of this check.
    pub(in crate::git_panel) fn told(&self) -> Option<String> {
        let (subject, read) = (self.subject.as_ref()?, self.read.as_ref()?);
        let pull = &subject.pull;
        Some(failures(pull.number, &pull.branch, &[&subject.check], &[Some(read.log.clone())]))
    }

    fn scroll_by(&mut self, by: f32, cx: &mut Context<Self>) {
        let least = -self.scroll.max_offset().y.max(px(0.0));
        let offset = self.scroll.offset();
        let y = (offset.y - px(by)).clamp(least, px(0.0));
        self.scroll.set_offset(gpui::point(offset.x, y));
        cx.notify();
    }

    fn page(&self) -> f32 {
        (f32::from(self.scroll.bounds().size.height) - LINE).max(LINE)
    }

    fn render_head(&self, subject: &Subject, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let width = f32::from(self.head_at.get().size.width);
        let check = &subject.check;
        let mut about = vec![check.note.clone().unwrap_or_else(|| "failed".into())];
        about.extend(check.workflow.as_deref().map(visible_name));
        about.extend(check.took.map(duration));
        let press = |id: &'static str, label: SharedString, on: bool| {
            Button::new(id, label).size(Size::Compact).disabled(!on)
        };
        let there = self.read.is_some();
        let roomy = width == 0.0 || width >= ROOM_FOR_ALL;
        let copy = roomy.then(|| {
            press("log-copy", "Copy".into(), there).on_press(cx.listener(
                |this, _: &Pressed, window, cx| {
                    let Some(read) = &this.read else { return };
                    cx.write_to_clipboard(ClipboardItem::new_string(read.log.text()));
                    flash(window, cx, "Copied");
                },
            ))
        });
        let (pull, job) = (subject.pull.clone(), subject.job);
        let again = press("log-again", "Run again".into(), true).on_press(cx.listener(
            move |_, _: &Pressed, _, cx| cx.emit(LogOut::Again(Box::new(pull.clone()), job)),
        ));
        let agents = self.panel.upgrade().map(|panel| panel.read(cx).agents(cx));
        let agents = agents.unwrap_or_default();
        let tell = press("log-tell", "Send to the agent".into(), there && !agents.is_empty())
            .menu(agents.len() > 1)
            .on_press(cx.listener(|_, _: &Pressed, _, cx| cx.emit(LogOut::Agent)));
        let tell = div().relative().child(tell).children(notes::anchor(agents.len()));
        let tell = Tip::new("log-tell-tip", notes::tip_of(&agents, "The end of the log"), tell);
        let close = nav_button("log-close", icons::CLOSE, t)
            .debug_selector(|| "log-close".into())
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(LogOut::Close)));
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(10.0))
            .py(px(6.0))
            .text_size(px(tokens::UI_FONT_XS))
            .child(probe(&self.head_at))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .child(cut_text("log-name", visible_name(&check.name)))
                    .children(roomy.then(|| {
                        cut_text("log-about", about.join(" \u{b7} ")).text_color(hsla(t.text_dim))
                    })),
            )
            .children(copy)
            .child(Tip::new("log-again-tip", AGAIN, again).flex_none())
            .child(tell.flex_none())
            .child(Tip::new("log-close-tip", "Close (Esc)", close).flex_none())
    }

    fn render_read(&self, read: &Read, t: &ChromeTheme) -> AnyElement {
        let faint = |text: String| div().text_color(hsla(t.text_faint)).child(text);
        let cut =
            read.log.cut.then(|| faint("Only the last lines".into()).pb(px(tokens::SPACE_SM)));
        let steps = read.steps.iter().map(|(name, text)| {
            let name = div()
                .pb(px(tokens::SPACE_XS))
                .font_family(trunkr_ui::ui_font())
                .font_weight(FontWeight::MEDIUM)
                .child(name.clone());
            div()
                .flex()
                .flex_col()
                .flex_none()
                .pb(px(tokens::SPACE_MD))
                .child(name)
                .child(div().flex().flex_col().text_color(hsla(t.text_dim)).child(text.clone()))
        });
        let rows = div()
            .flex()
            .flex_col()
            .px(px(10.0))
            .font_family(trunkr_ui::term_font())
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(px(LINE))
            .children(cut)
            .children(steps);
        div()
            .flex_1()
            .min_h(px(0.0))
            .child(ScrollArea::new("log-lines", &self.scroll).child(rows))
            .into_any_element()
    }
}

impl Render for LogDoc {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::paper(cx).chrome;
        let Some(subject) = &self.subject else { return div().into_any_element() };
        self.drawn = self.scroll.offset().y;
        let body = match (&self.read, &self.failed) {
            (Some(read), _) => self.render_read(read, &t),
            (None, Some(why)) => {
                let line = cut_text("log-failed", why.clone()).max_w_full();
                middle().child(line.text_color(hsla(t.text_faint))).into_any_element()
            }
            (None, None) => {
                let wait = || running("log-reading", "Reading\u{2026}", &t, cx);
                middle().children(self.slow.then(wait)).into_any_element()
            }
        };
        let head = self.render_head(subject, &t, cx);
        if self.read.is_some() && self.to_end > 0 {
            self.to_end -= 1;
            self.scroll.scroll_to_bottom();
            let view = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        let line = div().flex_none().h(trunkr_ui::line()).bg(hsla(t.border));
        let focus = self.focus.clone();
        let finder = finder::render(self, &t, cx);
        let body = div().relative().flex().flex_col().flex_1().min_h(px(0.0)).child(body);
        finder::hears(div(), cx)
            .key_context(LOG)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_color(hsla(t.text))
            // As in the diff: a press anywhere in here gives the document the keys, and none of its
            // buttons. A press on the text takes them from there, to select and copy.
            .capture_any_mouse_down(move |_, window, cx| {
                window.prevent_default();
                window.focus(&focus, cx);
            })
            .on_action(cx.listener(|_, _: &CloseLog, _, cx| cx.emit(LogOut::Close)))
            .on_action(cx.listener(|this, _: &LineUp, _, cx| this.scroll_by(-LINE, cx)))
            .on_action(cx.listener(|this, _: &LineDown, _, cx| this.scroll_by(LINE, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.scroll_by(-this.page(), cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.scroll_by(this.page(), cx)))
            .on_action(cx.listener(|this, _: &ToStart, _, cx| this.scroll_by(-1e9, cx)))
            .on_action(cx.listener(|this, _: &ToEnd, _, cx| this.scroll_by(1e9, cx)))
            .child(head)
            .child(line)
            .children(finder.line)
            .child(body.children(finder.over))
            .into_any_element()
    }
}

impl LogDoc {
    /// Shows what was found in the step `at`. `here`: the one of all that is stepped to.
    fn lay(&self, at: usize, here: Option<usize>, cx: &mut Context<Self>) {
        let Some((_, text)) = self.read.as_ref().and_then(|read| read.steps.get(at)) else {
            return;
        };
        let from = self.hits.partition_point(|(step, _)| *step < at);
        let hits = self.hits[from..].iter().take_while(|(step, _)| *step == at);
        let hits = hits.zip(from..).map(|((_, part), n)| (part.clone(), here == Some(n)));
        let ink = hsla(crate::theme::paper(cx).chrome.text_dim);
        let found = FoundLook::of(cx).over(Vec::new(), hits, ink);
        let here = here.and_then(|n| self.hits.get(n)).map(|(_, part)| part.clone());
        text.update(cx, |text, cx| text.show_found(found, here, cx));
    }
}

impl Finds for LogDoc {
    fn finder(&mut self) -> &mut Option<Finder> {
        &mut self.finder
    }

    fn can_find(&self) -> bool {
        self.read.is_some()
    }

    fn look_for(&mut self, query: &str, cx: &mut Context<Self>) -> usize {
        let Some(read) = &self.read else { return 0 };
        self.hits.clear();
        for (at, (_, text)) in read.steps.iter().enumerate() {
            let found = find_text::matches(text.read(cx).content(cx), query);
            self.hits.extend(found.into_iter().map(|part| (at, part)));
        }
        if query.is_empty() {
            self.hit = None;
        }
        for at in 0..read.steps.len() {
            self.lay(at, None, cx);
        }
        cx.notify();
        self.hits.len()
    }

    fn first(&self, window: &Window, cx: &App) -> Option<usize> {
        let last = self.hits.len().checked_sub(1)?;
        let read = self.read.as_ref()?;
        // While more is typed the match stays the one it was; else it is looked for from the first
        // line in view.
        let marked = || {
            read.steps.iter().enumerate().find_map(|(at, (_, text))| {
                let part = text.read(cx).marked(cx);
                (self.hit.is_some() && !part.is_empty()).then_some((at, part.start))
            })
        };
        let top = self.scroll.bounds().origin;
        let in_view = || {
            let begins =
                |text: &Entity<ReadText>| text.read(cx).top(cx).is_some_and(|y| y <= top.y);
            let at = read.steps.iter().rposition(|(_, text)| begins(text))?;
            Some((at, read.steps[at].1.read(cx).at(top, window, cx)))
        };
        let from = marked().or_else(in_view).unwrap_or_default();
        let at = self.hits.partition_point(|(step, part)| (*step, part.start) < from);
        Some(if at > last { 0 } else { at })
    }

    fn show_match(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((step, part)), Some(read)) = (self.hits.get(n).cloned(), &self.read) else {
            return;
        };
        self.hit = Some(n);
        for (at, (_, text)) in read.steps.iter().enumerate() {
            let here = at == step;
            let had = !text.read(cx).marked(cx).is_empty();
            text.update(cx, |text, cx| text.mark(if here { part.clone() } else { 0..0 }, cx));
            if here || had {
                self.lay(at, here.then_some(n), cx);
            }
        }
        self.to_end = 0;
        let Some(y) = read.steps[step].1.read(cx).row_top(part.start, window, cx) else { return };
        // Where it is on screen now, as it was drawn at another place.
        let view = self.scroll.bounds();
        let y = y + self.scroll.offset().y - self.drawn;
        if y < view.top() || y + px(LINE) > view.bottom() {
            self.scroll_by(f32::from(y - view.center().y), cx);
        }
        cx.notify();
    }

    fn own_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn wide(&self) -> Pixels {
        self.head_at.get().size.width
    }
}

#[cfg(test)]
impl LogDoc {
    /// While its find bar is open: the marked match, and how many there are.
    pub(in crate::git_panel) fn finds(&self, cx: &App) -> Option<(Option<String>, usize)> {
        self.finder.as_ref()?;
        let text = self.hit.and_then(|hit| {
            let (step, _) = self.hits.get(hit)?;
            let text = self.read.as_ref()?.steps[*step].1.read(cx);
            Some(text.content(cx)[text.marked(cx)].to_owned())
        });
        Some((text, self.hits.len()))
    }

    /// What it shows, line by line; `None` while it is closed.
    pub(in crate::git_panel) fn says(&self) -> Option<Vec<String>> {
        self.subject.as_ref()?;
        Some(match (&self.read, &self.failed) {
            (Some(read), _) => read.log.text().lines().map(str::to_owned).collect(),
            (None, Some(why)) => vec![why.clone()],
            (None, None) => vec!["Reading".into()],
        })
    }
}
