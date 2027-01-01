//! The one button under the message: it does the next sensible step and says which. What that is, and
//! doing it, is [`trunkr_git::steps`]'; here it is drawn and pressed. The arrow at its end opens the
//! other ways, and the line under it says what happened.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::{App, Context, Div, Focusable, FontWeight, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::git_names::topic_branch;
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{BRANCH_MOVED, NO_IDENTITY};
use trunkr_git::graph::Oid;
use trunkr_git::operation::Kind;
use trunkr_git::pulls::RowPull;
use trunkr_git::remote::{Apart, Standing, Step, There, is_no_answer};
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::steps::{
    After, Join, Next, Order, Plan, Pull, Report, Scene, Stage, Stopped, ToCommit, is_done, next,
};
use trunkr_ui::{
    Button, IconButton, IconKind, MenuFamily, MenuItem, Pressed, PromptOptions, Size, Tip,
    cut_text, flash_by, flash_refused, hsla, menu_anchor, motion, open_dropdown, open_dropdown_off,
    pressable, prompt, rest_pointer, rpx,
};

use super::remote::{PULL_FIRST, both_sides, why_not_force};
use super::{Asked, CANCELLED, GitPanel, Job, NOT_READ, Open, Part, SAID_FOR, Shows, keeps_keys};
use crate::icons::{self, icon};
use crate::workspace::branch_check;
use crate::workspace::onboarding::probe;
use crate::workspace::{Message, say};

const HEIGHT: f32 = 36.0;
/// How wide the arrow at its end is.
const ARROW: f32 = 36.0;
/// The line under it has its room from the start: the list does not move under the pointer. As much
/// is above its words as below them.
const LINE: f32 = 32.0;
/// How long what was done is said where something can be pressed for it.
const OFFER_FOR: Duration = Duration::from_secs(12);

/// Its own commits and theirs come together.
const PULL: Asked = Asked { title: "Pull now?", what: "It changes files.", yes: "Pull" };

/// The base comes into the branch of a pull request.
const UPDATE: Asked = Asked { title: "Update now?", what: "It changes files.", yes: "Update" };

const NO_MESSAGE: &str = "Write a message first";
/// Shows the part that says how.
const TO_GITHUB: &str = "Put on GitHub\u{2026}";
const NEW_BRANCH: &str = "On a new branch, whose name you give it";

/// What was pressed, to go on with after a question.
#[derive(Clone)]
pub(super) struct Press {
    pub(super) plan: Plan,
    /// It leads to a new pull request.
    pull_request: bool,
    /// It takes in what is new in this branch, which the pull request goes into.
    updates: Option<String>,
}

impl Press {
    /// What it is called, after the step it begins with.
    pub(super) fn name(&self) -> &'static str {
        match self.plan.first() {
            _ if self.updates.is_some() => "Update",
            Stage::Branch | Stage::Commit => "Commit",
            Stage::Pull => "Pull",
            Stage::Push | Stage::Publish => "Push",
        }
    }
}

type Go = Rc<dyn Fn(&mut GitPanel, &mut Window, &mut Context<GitPanel>)>;

/// Something to press beside the line that says what happened.
pub(super) struct Offer {
    pub(super) label: &'static str,
    pub(super) go: Go,
    /// The commit it takes back: its row offers no Undo of its own meanwhile.
    pub(super) of: Option<Oid>,
}

impl Offer {
    pub(super) fn new(
        label: &'static str,
        go: impl Fn(&mut GitPanel, &mut Window, &mut Context<GitPanel>) + 'static,
    ) -> Offer {
        Offer { label, go: Rc::new(go), of: None }
    }
}

/// The line under the button: what was done, for a while, or what went wrong, until it is closed, the
/// next thing begins, or it is not true any more.
pub(super) struct Word {
    pub(super) text: SharedString,
    pub(super) bad: bool,
    offer: Option<Offer>,
    until: Until,
    _over: Option<gpui::Task<()>>,
}

impl Word {
    pub(super) fn new(text: impl Into<SharedString>, bad: bool, until: Until) -> Word {
        Word { text: text.into(), bad, offer: None, until, _over: None }
    }

    /// The commit its button takes back.
    pub(super) fn takes_back(&self) -> Option<Oid> {
        self.offer.as_ref()?.of
    }
}

/// When what went wrong is over without a step in the panel: somebody did it in a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Until {
    /// Nothing that is read says so.
    Closed,
    /// Nothing is left to push.
    Pushed,
    /// Both sides are the same: a forced push can have nothing to push, but commits to take away.
    Level,
    /// The remote answered after this, a fetch or a push of the commits that were left then.
    Heard(SystemTime, u32),
    /// No file is in conflict.
    Resolved,
}

/// The button's picture.
fn glyph(order: Order) -> &'static [u8] {
    match order {
        Order { pull_request: true, .. } => icons::GIT_PULL,
        Order { pull: true, push: true, .. } => icons::TRANSFER,
        Order { push: true, .. } => icons::UP,
        Order { pull: true, .. } => icons::DOWN,
        _ => icons::CHECK,
    }
}

/// Where its steps lead, for its tooltip. `None`: nowhere.
fn where_to(order: Order, standing: &Standing) -> Option<String> {
    let name = |there: Option<&There>| Some(visible_name(there?.shown()));
    let target = standing.target.as_ref();
    let apart = target.and_then(|target| target.apart);
    match (order.pull, order.push) {
        _ if order.branch => Some(NEW_BRANCH.into()),
        (true, true) if !order.commit => {
            let there = visible_name(target?.shown());
            Some(both_sides(apart?, &there))
        }
        (true, false) => Some(format!("From {}", name(standing.pull_from())?)),
        (_, true) if target.is_none() => Some("Asks for the remote".into()),
        (_, true) => Some(format!("To {}", name(target)?)),
        (false, false) => None,
    }
}

fn with_key(says: Option<String>) -> String {
    let key = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
    says.map_or(key.into(), |says| format!("{says} ({key})"))
}

impl GitPanel {
    pub(super) fn scene<'a>(&self, open: &'a Open, cx: &App) -> Scene<'a> {
        let conflicts = open.changes.status.conflicts;
        Scene {
            ticked: open.ticked.count(),
            files: open.changes.entries.iter().filter(|entry| entry.conflict.is_none()).count(),
            conflicts,
            operation: open.operation.as_ref().map(|open| open.kind),
            amend: self.is_amending(),
            after: self.ways.get(&open.at.repository()).copied().unwrap_or_default(),
            standing: &open.standing,
            pull: match (self.pulls.read(cx).known(), &self.merged) {
                (Pull::Unknown, Some(merged)) => Pull::Merged(merged.number),
                (known, _) => known,
            },
            begun: !open.changes.status.oid.is_empty(),
        }
    }

    /// The button and Ctrl+Enter.
    pub(super) fn press_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        match next(&self.scene(open, cx)) {
            Next::Do { order, .. } => self.begin(order, Join::AsSet, None, window, cx),
            Next::Overwrite => self.ask_force(window, cx),
            Next::Pull(number, _) => match self.finishes(number, cx) {
                Some((pull, _)) => self.finish_pull(pull, window, cx),
                None => self.show_pull(window, cx),
            },
            Next::Say(why) => self.refuse(why, window, cx),
        }
    }

    /// The pull request of what is checked out, where its project knows that it was merged.
    pub(super) fn merged_here(&self, cx: &App) -> Option<RowPull> {
        let (open, workspace) = (self.open()?, self.workspace.upgrade()?);
        let branch = open.standing.branch.as_deref()?;
        workspace.read(cx).merged_in(&open.at.disk, &open.at.root, branch)
    }

    /// The merged pull request `number`, which can be finished here, and what that does.
    fn finishes(&self, number: u64, cx: &App) -> Option<(RowPull, SharedString)> {
        let pull = self.merged.clone().filter(|pull| pull.number == number)?;
        let at = self.checkout()?;
        let workspace = self.workspace.upgrade()?;
        let tip = workspace.read(cx).finish_tip(&at.disk, &at.root, &pull.base)?;
        Some((pull, tip))
    }

    /// "Finish": what is left to do here for the merged pull request of what is checked out.
    pub(super) fn finish_pull(
        &mut self,
        pull: RowPull,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open() else { return };
        let (at, Some(branch)) = (open.at.clone(), open.standing.branch.clone()) else { return };
        let workspace = self.workspace.clone();
        // It asks this view what is not saved.
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |ws, cx| ws.finish_at(&at, &branch, &pull, window, cx));
        });
    }

    /// Why nothing was done, at the button.
    fn refuse(&self, why: &str, window: &Window, cx: &mut App) {
        let button = self.button_at.get();
        let shows = button.size.width > px(0.0);
        let at = if shows { button } else { self.name_at.get() };
        flash_by(window, cx, at, Err::<&str, _>(why.to_owned()));
    }

    /// The part "Pull request", with the keyboard in it.
    pub(super) fn show_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_part(Part::PullRequest, cx);
        window.focus(&self.pulls.read(cx).focus(), cx);
    }

    /// Takes the steps of `order`. `to`: the remote the user named for it.
    pub(super) fn begin(
        &mut self,
        order: Order,
        join: Join,
        to: Option<There>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(order.commit || order.pull || order.push) {
            return self.show_pull(window, cx);
        }
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        if self.read_to != self.writes {
            return self.refuse(NOT_READ, window, cx);
        }
        let Some(open) = self.open() else { return };
        let commit = match order.commit {
            false => match open.in_the_way() {
                Some(why) => return self.refuse(why, window, cx),
                None => None,
            },
            true => {
                let draft = self.draft().cloned().unwrap_or_default();
                if draft.text.trim().is_empty() {
                    window.focus(&self.message.focus_handle(cx), cx);
                    return self.refuse(NO_MESSAGE, window, cx);
                }
                let (shown, amend) = ((*open.ticked).clone(), draft.amend.is_some());
                Some(ToCommit { message: draft.text, shown, amend })
            }
        };
        let mut standing = open.standing.clone();
        if let Some(to) = to {
            (standing.target, standing.set_upstream) = (Some(to), true);
        }
        if order.push && standing.target.is_none() {
            let items = self.remote_items(order, cx);
            let at = (self.button_at.get(), Align::Left);
            return open_dropdown_off(window, cx, MenuFamily::Floating, at, items);
        }
        let plan = Plan { join, ..Plan::new(order, &standing, commit) };
        let press = Press { plan, pull_request: order.pull_request, updates: None };
        if order.branch {
            return self.ask_branch_for(at, press, window, cx);
        }
        // Its own commits and theirs come together: the files change under whoever works here.
        let ahead = standing.target.and_then(|there| there.apart).is_some_and(|it| it.ahead > 0);
        if order.pull && (order.commit || ahead) {
            return self.past_agent(&at.clone(), PULL, window, cx, |this, window, cx| {
                if this.may_start(&at, window, cx) {
                    this.run_plan(at, press, window, cx)
                }
            });
        }
        self.run_plan(at, press, window, cx);
    }

    /// "Update from main" on the pull request of the branch checked out: takes in what is new in the
    /// branch it goes into, and pushes that.
    pub(super) fn update_from(&mut self, from: There, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        let Some(open) = self.open() else { return };
        let standing = &open.standing;
        let behind =
            standing.target.as_ref().and_then(|to| to.apart).is_some_and(|it| it.behind > 0);
        if let Some(why) = open.in_the_way().or(behind.then_some(PULL_FIRST)) {
            return flash_refused(window, cx, why);
        }
        let plan = Plan {
            branch: standing.branch.clone(),
            pull: Some(from.clone()),
            join: Join::Merge,
            push: standing.target.clone().map(|to| (to, standing.set_upstream)),
            ..Plan::default()
        };
        let updates = Some(visible_name(&from.name));
        let press = Press { plan, pull_request: false, updates };
        self.past_agent(&at.clone(), UPDATE, window, cx, move |this, window, cx| {
            if this.may_start(&at, window, cx) {
                this.run_plan(at, press, window, cx)
            }
        });
    }

    /// Asks for the branch that `press` is done on, instead of the one everybody's work goes to.
    fn ask_branch_for(
        &mut self,
        at: RepoAt,
        press: Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = press.plan.commit.as_ref().map(|commit| commit.message.trim());
        let subject = message.and_then(|text| text.lines().next()).unwrap_or_default();
        let opts = PromptOptions {
            title: "New branch for the pull request".into(),
            initial: topic_branch(subject).unwrap_or_default().into(),
            placeholder: "Branch name".into(),
            ok_label: "Commit and push".into(),
            cancel_label: "Cancel".into(),
            validate: Some(branch_check()),
        };
        let this = cx.weak_entity();
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) && this.may_start(&at, window, cx) {
                    let plan = press.plan.on_new_branch(&name);
                    this.run_plan(at, Press { plan, ..press }, window, cx);
                }
            });
        });
    }

    /// Does what was pressed, step by step, and says which one runs. The caller has seen that nothing
    /// else does.
    pub(super) fn run_plan(
        &mut self,
        at: RepoAt,
        press: Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if press.plan.commit.is_some() {
            // What Claude still writes would be the next one's.
            self.stop_writing(&at.key());
        }
        let watch = Watch::default();
        let job = Job::watched(Shows::Button, press.plan.first().says(), &watch);
        let (tell, hear) = async_channel::unbounded::<Stage>();
        let (key, plan, on) = (at.key(), press.plan.clone(), at.clone());
        cx.spawn(async move |this, cx| {
            while let Ok(stage) = hear.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let job = this.busy.get_mut(&key).map(|busy| &mut busy.job);
                    if let Some(job) = job.filter(|job| job.shows == Shows::Button) {
                        job.says = stage.says();
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let work = move |git: &Git, at: &RepoAt| {
            git.carry_out(at, &plan, &watch, &|stage| {
                let _ = tell.try_send(stage);
            })
        };
        self.run(at, job, window, cx, work, move |this, report, here, window, cx| {
            this.reported(on, press, report, here, window, cx)
        });
    }

    /// Says how it went, and offers what helps.
    fn reported(
        &mut self,
        at: RepoAt,
        mut press: Press,
        report: Report,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if report.branch.is_some() {
            press.plan = press.plan.branch_made();
        }
        if let (Some(_), Some(commit)) = (report.committed, &press.plan.commit) {
            self.after_commit(&at, &commit.message, here, cx);
        }
        if report.pushed.is_some() || report.pulled.is_some() {
            self.heard_from(&at);
        }
        let what = press.name();
        let (done, trouble) = (report.done(), report.trouble());
        let Some(Stopped { why, ahead, at: stage, conflicts }) = report.stopped else {
            let updated = press.updates.map(|base| format!("Up to date with {base}"));
            // A commit in a project that is nowhere else: the next step is GitHub.
            let nowhere = report.committed.is_some() && self.has_no_remote();
            match updated.or(done) {
                Some(done) if nowhere && here && self.in_panel => {
                    let go = Offer::new(TO_GITHUB, |this, window, cx| this.show_pull(window, cx));
                    self.say_done(done, Some(go), cx)
                }
                Some(done) => self.worked(what, done, here, window, cx),
                None => {}
            }
            if press.pull_request && here && self.in_panel {
                self.show_pull(window, cx);
            }
            return;
        };
        if why == NO_IDENTITY && here {
            // As the button that was pressed: it pushes too.
            let plan = &press.plan;
            let says = match (&plan.commit, &plan.pull, &plan.push) {
                (Some(_), None, Some(_)) => "Commit and push",
                (Some(_), Some(_), Some(_)) => "Commit and sync",
                (None, Some(_), Some(_)) => "Sync",
                _ => what,
            };
            let go_on = move |this: &mut Self, at, window: &mut Window, cx: &mut Context<Self>| {
                this.run_plan(at, press, window, cx)
            };
            return self.ask_identity(at, what, says, go_on, window, cx);
        }
        if why == CANCELLED {
            // The user ended it: what was done until then is all there is to say.
            if let Some(done) = done {
                self.worked(what, done, here, window, cx);
            }
            return;
        }
        let until = match stage {
            Stage::Push | Stage::Publish => Until::Pushed,
            _ if conflicts => Until::Resolved,
            Stage::Pull => self.until_answered(&why),
            Stage::Branch | Stage::Commit => Until::Closed,
        };
        self.failed_until(until, what, trouble.unwrap_or(why), here, window, cx);
        if conflicts && here && press.updates.is_some() {
            // The bar over them says what there is to do.
            self.show_part(Part::Changes, cx);
        }
        // What the push met was not known here: it is taken in first, and then it goes out.
        let Some((to, set_upstream)) = press.plan.push.filter(|_| ahead) else { return };
        let plan = Plan {
            branch: press.plan.branch,
            pull: Some(to.clone()),
            push: Some((to, set_upstream)),
            ..Plan::default()
        };
        let again = Press { plan, pull_request: press.pull_request, updates: None };
        let go = Offer::new("Pull and push again", move |this, window, cx| {
            let (at, again) = (at.clone(), again.clone());
            if !this.still_at(&at, window, cx) {
                return;
            }
            this.past_agent(&at.clone(), PULL, window, cx, |this, window, cx| {
                if this.may_start(&at, window, cx) {
                    this.run_plan(at, again, window, cx)
                }
            })
        });
        self.offer(go, cx);
    }

    /// The branch on screen cannot be pushed: the repository has no remote at all.
    fn has_no_remote(&self) -> bool {
        let here = self.open().map(|open| (&open.standing, &open.changes.status.branch));
        here.is_some_and(|(standing, branch)| branch.is_some() && !standing.has_remote())
    }

    /// Says what worked: at the button, or as a message where nobody sees the tab.
    pub(super) fn worked(
        &mut self,
        what: &'static str,
        said: impl Into<SharedString>,
        here: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match here && self.in_panel {
            true => self.say_done(said, None, cx),
            false => say(window, cx, Message::news(what, said.into())),
        }
    }

    /// Says for a while what was done, with something to press for it.
    pub(super) fn say_done(
        &mut self,
        said: impl Into<SharedString>,
        offer: Option<Offer>,
        cx: &mut Context<Self>,
    ) {
        let long = if offer.is_some() { OFFER_FOR } else { SAID_FOR };
        let over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(long).await;
            let _ = this.update(cx, |this, cx| {
                this.word = None;
                cx.notify();
            });
        });
        let word = Word::new(said, false, Until::Closed);
        self.word = Some(Word { offer, _over: Some(over), ..word });
        cx.notify();
    }

    /// Says what went wrong, until it is closed.
    pub(super) fn say_trouble(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.word = Some(Word::new(why, true, Until::Closed));
        cx.notify();
    }

    /// For a fetch, or the pull behind it, that failed with `why` just now.
    pub(super) fn until_answered(&self, why: &str) -> Until {
        let left = self.open().and_then(Open::to_push).unwrap_or(0);
        if is_no_answer(why) { Until::Heard(SystemTime::now(), left) } else { Until::Closed }
    }

    /// Says no more what went wrong once a read of the checkout shows that it is over.
    pub(super) fn end_word(&mut self) {
        let Some((open, word)) = self.open().zip(self.word.as_ref()) else { return };
        let over = match word.until {
            Until::Closed => false,
            Until::Pushed => open.to_push() == Some(0),
            Until::Level => open.apart() == Some(Apart::default()),
            Until::Heard(said, left) => {
                self.fetched(open) > Some(said) || open.to_push().is_some_and(|now| now < left)
            }
            Until::Resolved => open.changes.status.conflicts == 0,
        };
        if over {
            self.word = None;
        }
    }

    /// The button is back where a pointer may still rest that pressed it: nobody asks what it does.
    pub(super) fn button_is_back(&self, window: &Window, cx: &mut App) {
        if self.button_at.get().contains(&window.mouse_position()) {
            rest_pointer(window, cx);
        }
    }

    /// `tip`, of the button, above it while the line under it says something: it would lie on that.
    fn clear_of_word(&self, tip: Tip) -> Tip {
        if self.word.is_some() { tip.above() } else { tip }
    }

    /// Something to press beside what went wrong.
    pub(super) fn offer(&mut self, offer: Offer, cx: &mut Context<Self>) {
        if let Some(word) = self.word.as_mut().filter(|word| word.bad) {
            word.offer = Some(offer);
            cx.notify();
        }
    }

    /// The line that says what happened.
    pub(super) fn render_word(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let word = self.word.as_ref()?;
        let offer = word.offer.as_ref().map(|offer| {
            let go = offer.go.clone();
            let press = cx.listener(move |this, _: &Pressed, window, cx| {
                this.word = None;
                go(this, window, cx);
                cx.notify();
            });
            (offer.label, press)
        });
        let side = keeps_keys(div()).flex().flex_none().px(px(tokens::SPACE_MD));
        if !word.bad {
            let mark = icon(icons::CHECK, 14.0).text_color(hsla(t.added));
            let line = cut_text("git-said", word.text.clone());
            let line = div()
                .debug_selector(|| "git-said".into())
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w(px(0.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(mark)
                .child(line.min_w(px(0.0)));
            let side = side.h(px(LINE)).items_center().justify_between().gap(px(tokens::SPACE_SM));
            let offer = offer.map(|(label, press)| word_button("git-offer", label, t, press));
            return Some(side.child(line).children(offer.map(|offer| offer.mr(px(-6.0)))));
        }
        let close = IconButton::close("git-problem-close", IconKind::Nav).chrome(*t);
        let close = close.on_press(cx.listener(|this, _: &Pressed, _, cx| {
            this.word = None;
            cx.notify();
        }));
        // It is there to be read: a long one goes on in the next line.
        let line = div()
            .flex_1()
            .min_w(px(0.0))
            .py(px(7.0))
            .line_clamp(4)
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.danger))
            .child(word.text.clone());
        let line = div()
            .debug_selector(|| "git-problem".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            // The × stands where the list's buttons do.
            .mr(px(-tokens::SPACE_XS))
            .child(line)
            .child(close);
        Some(side.flex_col().child(line).children(offer.map(|(label, press)| {
            let offer = Button::new("git-offer", label).size(Size::Compact).on_press(press);
            div().flex().pb(px(tokens::SPACE_SM)).child(offer)
        })))
    }

    /// The button, and the line under it.
    pub(super) fn render_steps(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> [Option<Div>; 2] {
        let word = self.render_word(t, cx);
        // Where there is no button, what was done takes the place of the line that says so.
        let done = self.word.as_ref().is_some_and(|word| !word.bad);
        let rests = self.job().is_none_or(|job| job.shows != Shows::Button)
            && matches!(next(&self.scene(open, cx)), Next::Say(_));
        match done && rests {
            true => [word.map(|word| word.h(px(HEIGHT))), Some(quiet_line())],
            false => [self.render_next(open, t, cx), word.or_else(|| Some(quiet_line()))],
        }
    }

    /// The button. `None`: another bar says what is next.
    fn render_next(&self, open: &Open, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let running = self.job().filter(|job| job.shows == Shows::Button);
        let scene = self.scene(open, cx);
        if running.is_none() && scene.operation.is_some_and(|kind| kind != Kind::Merge) {
            return None;
        }
        let accent = Look { on: t.accent, over: t.primary_hover(), text: t.accent_contrast };
        let quiet = Look { on: t.button(), over: t.button_hover(), text: t.text };
        let press = cx.listener(|this, _: &Pressed, window, cx| this.press_next(window, cx));
        let button = match (running, next(&scene)) {
            (Some(job), _) => {
                let ring = motion::spinner("git-next-runs", 14.0, hsla(accent.text), cx);
                let face = face(accent, None).child(ring).child(job.says);
                let end = job.watch.clone().map(|watch| {
                    let end = end("git-stop", icons::CLOSE, accent);
                    let end = pressable("git-stop", end, 0.0, move |_, _, _| watch.cancel());
                    Tip::new("git-stop-tip", "Cancel", end).flex_none()
                });
                joined(accent, face, end)
            }
            (None, Next::Do { label, order }) => {
                let tip = with_key(where_to(order, scene.standing));
                let end = match scene.amend {
                    true => {
                        let end = end("git-amend-cancel", icons::CLOSE, accent);
                        let stop = cx.listener(|this, _: &Pressed, _, cx| this.stop_amend(cx));
                        let end = pressable("git-amend-cancel", end, 0.0, stop);
                        Tip::new("git-ways-tip", "Leave the last commit as it is", end)
                    }
                    false => self.render_ways(accent, cx),
                };
                let face =
                    pressable("git-next", face(accent, Some((glyph(order), label))), 8.0, press);
                let face = self.clear_of_word(Tip::new("git-next-tip", tip, face));
                let face = face.flex_1().min_w(px(0.0));
                joined(accent, face, Some(self.clear_of_word(end).flex_none()))
            }
            (None, Next::Overwrite) => {
                let label = "Push and overwrite\u{2026}".to_owned();
                let face =
                    pressable("git-next", face(accent, Some((icons::UP, label))), 8.0, press);
                let tip =
                    "You changed commits that are pushed already. Shows first what is replaced";
                let face = self.clear_of_word(Tip::new("git-next-tip", tip, face));
                let face = face.flex_1().min_w(px(0.0));
                let end = self.clear_of_word(self.render_ways(accent, cx));
                joined(accent, face, Some(end.flex_none()))
            }
            (None, Next::Pull(number, _)) if self.finishes(number, cx).is_some() => {
                let tip = self.finishes(number, cx).map(|(_, tip)| tip.to_string());
                let workspace = self.workspace.upgrade();
                let goes = workspace
                    .is_some_and(|ws| ws.read(cx).is_finishing(&open.at.disk, &open.at.root));
                if goes {
                    let ring = motion::spinner("git-next-runs", 14.0, hsla(accent.text), cx);
                    let face = face(accent, None).child(ring).child("Finishing\u{2026}");
                    joined(accent, face, None)
                } else {
                    let label = Some((icons::CHECK, format!("Finish #{number}")));
                    let face = pressable("git-next", face(accent, label), 8.0, press);
                    let face = self.clear_of_word(Tip::new("git-next-tip", with_key(tip), face));
                    let end = self.clear_of_word(self.render_ways(accent, cx));
                    joined(accent, face.flex_1().min_w(px(0.0)), Some(end.flex_none()))
                }
            }
            (None, Next::Pull(number, word)) => {
                let label = format!("{word} #{number}");
                let face =
                    pressable("git-next", face(quiet, Some((icons::GIT_PULL, label))), 8.0, press);
                let tip = with_key(Some("Shows the pull request".into()));
                let face = self.clear_of_word(Tip::new("git-next-tip", tip, face));
                let face = face.flex_1().min_w(px(0.0));
                let end = self.clear_of_word(self.render_ways(quiet, cx));
                joined(quiet, face, Some(end.flex_none()))
            }
            (None, Next::Say(line)) => {
                let mark = is_done(line).then(|| {
                    let mark = icon(icons::CHECK, 14.0).text_color(hsla(t.text_faint));
                    div().debug_selector(|| "git-all-done".into()).flex_none().child(mark)
                });
                div()
                    .debug_selector(|| "git-nothing".into())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(HEIGHT))
                    .text_color(hsla(t.text_dim))
                    .children(mark)
                    .child(cut_text("git-nothing", line).min_w(px(0.0)))
            }
        };
        let button = button.relative().child(probe(&self.button_at));
        Some(keeps_keys(div()).flex_none().px(px(tokens::SPACE_MD)).child(button))
    }

    /// The arrow at the button's end.
    fn render_ways(&self, look: Look, cx: &mut Context<Self>) -> Tip {
        let end = end("git-ways", icons::CHEVRON, look).child(menu_anchor(Align::Right));
        let open = cx.listener(|this, _: &Pressed, window, cx| {
            let items = this.ways(cx);
            open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
        });
        Tip::new("git-ways-tip", "Other ways", pressable("git-ways", end, 0.0, open))
    }

    /// What else can be done here.
    fn ways(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let Some(open) = self.open() else { return Vec::new() };
        let scene = self.scene(open, cx);
        let mut items = Vec::new();
        if scene.ticked > 0 || scene.operation.is_some() {
            items.extend(self.commit_ways(open, &scene, cx));
            items.push(MenuItem::Separator);
        } else if let Some(Step::Sync(_)) = scene.standing.next_step() {
            items.extend(self.join_ways(open, cx));
            items.push(MenuItem::Separator);
        }
        items.extend([self.amend_item(open, cx), self.aside_item(open, cx)]);
        items
    }

    /// Commit alone, and with what can come behind it. The one picked is the button's from then on.
    fn commit_ways(&self, open: &Open, scene: &Scene, cx: &Context<Self>) -> Vec<MenuItem> {
        let now = scene.after();
        let (at, repository) = (&open.at, open.at.repository());
        let way = |after: After, label: &'static str, glyph, why_not: Option<String>| {
            let (this, at, repository) = (cx.weak_entity(), at.clone(), repository.clone());
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        this.ways.insert(repository.clone(), after);
                        this.commit_with(after, window, cx);
                        cx.notify();
                    }
                });
            });
            let item = item.icon(glyph);
            let item = match after == After::PullRequest && scene.on_default() {
                true => item.tip(NEW_BRANCH),
                false => item,
            };
            match why_not {
                Some(why) => item.disabled().tip(why),
                None if after == now => item.right(with_key(None)),
                None => item,
            }
        };
        let standing = scene.standing;
        let no_push = match &standing.target {
            _ if scene.can_push() => None,
            _ if standing.branch.is_none() => Some("No branch is checked out"),
            _ if standing.removed => Some("This branch is gone from the remote"),
            Some(_) => Some("The remote has what you changed here since. Push alone, to see it"),
            None => Some("This repository has no remote"),
        };
        let no_push = no_push.map(str::to_owned);
        let no_pull = match scene.pull {
            _ if no_push.is_some() => no_push.clone(),
            Pull::Never => Some("This repository is not at GitHub".into()),
            Pull::Open(number) => Some(format!("It has #{number} already")),
            Pull::Merged(number) => Some(format!("#{number} is merged")),
            Pull::Possible | Pull::Unknown | Pull::Default => None,
        };
        let push = match (&standing.target, standing.branch.is_some() && standing.has_remote()) {
            // Several remotes, and nothing says which.
            (None, true) => {
                let order = Order { commit: true, push: true, ..Order::default() };
                MenuItem::submenu("Commit and push to", self.remote_items(order, cx))
                    .icon(icons::UP)
            }
            _ => way(After::Push, "Commit and push", icons::UP, no_push),
        };
        vec![
            way(After::Nothing, "Commit", icons::CHECK, None),
            push,
            way(After::PullRequest, "Commit, push, pull request", icons::GIT_PULL, no_pull),
        ]
    }

    /// Commits with `after` behind it, as the row said it. The files may have changed since it was
    /// there to be picked: whatever the button does by now is not what was asked for.
    fn commit_with(&mut self, after: After, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let scene = Scene { after, ..self.scene(open, cx) };
        match next(&scene) {
            Next::Do { order, .. } if order == scene.commit_and(after) => {
                self.begin(order, Join::AsSet, None, window, cx)
            }
            Next::Say(why) => self.refuse(why, window, cx),
            _ if scene.ticked == 0 => self.refuse("No file is ticked", window, cx),
            _ => self.refuse(BRANCH_MOVED, window, cx),
        }
    }

    /// How the commits of both sides can come together.
    fn join_ways(&self, open: &Open, cx: &Context<Self>) -> Vec<MenuItem> {
        let way = |label: &'static str, glyph, tip: &'static str, join: Join| {
            let (this, at) = (cx.weak_entity(), open.at.clone());
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        let order = Order { pull: true, push: true, ..Order::default() };
                        this.begin(order, join, None, window, cx);
                    }
                });
            });
            item.icon(glyph).tip(tip)
        };
        let merge = "Takes their commits in with a merge commit";
        let rebase = "Puts your commits on top of theirs";
        let rebase = way("Rebase and push", icons::UP, rebase, Join::Rebase);
        let rebase = match open.has_changes() {
            true => rebase.disabled().tip(trunkr_git::remote::COMMIT_FIRST),
            false => rebase,
        };
        let (this, at) = (cx.weak_entity(), open.at.clone());
        let force = MenuItem::item("Force push\u{2026}", move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.ask_force(window, cx)
                }
            });
        });
        let force = force.icon(icons::BOLT);
        let force = match why_not_force(&open.standing) {
            Some(why) => force.disabled().tip(why),
            None => force,
        };
        vec![way("Merge and push", icons::BRANCH, merge, Join::Merge), rebase, force]
    }
}

/// The colours of the button's parts.
#[derive(Clone, Copy)]
struct Look {
    on: Rgba,
    over: Rgba,
    text: Rgba,
}

/// The part that is pressed.
fn face(look: Look, says: Option<(&'static [u8], String)>) -> gpui::Stateful<Div> {
    let pressed = says.is_some();
    let (glyph, label) = says.unzip();
    div()
        .id("git-next")
        .debug_selector(|| "git-next".into())
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .rounded_l(rpx(tokens::CTL_RADIUS))
        .when(pressed, |d| d.hover(|s| s.bg(hsla(look.over))))
        .children(glyph.map(|glyph| icon(glyph, 16.0).text_color(hsla(look.text))))
        .children(label.map(|label| cut_text("git-next-label", label).min_w(px(0.0))))
}

/// The arrow's part, or the × in its place.
fn end(id: &'static str, glyph: &'static [u8], look: Look) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(ARROW))
        .h_full()
        .rounded_r(rpx(tokens::CTL_RADIUS))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(look.over)))
        .child(icon(glyph, 16.0).text_color(hsla(look.text)))
}

/// Both of them as one button, with a thin line between.
fn joined(look: Look, face: impl IntoElement, end: Option<Tip>) -> Div {
    let line = || div().flex_none().w(px(1.0)).h_full().bg(hsla(look.text).opacity(0.25));
    div()
        .flex()
        .w_full()
        .h(px(HEIGHT))
        .rounded(rpx(tokens::CTL_RADIUS))
        .bg(hsla(look.on))
        .text_size(px(tokens::UI_FONT_MD))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(look.text))
        .child(face)
        .children(end.map(|end| div().flex().flex_none().h_full().child(line()).child(end)))
}

/// A word to press at the end of a line, no higher than the line.
pub(super) fn word_button(
    id: &'static str,
    label: &'static str,
    t: &ChromeTheme,
    press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> Div {
    let word = div()
        .id(id)
        .debug_selector(move || id.into())
        .px(px(6.0))
        .py(px(2.0))
        .rounded(rpx(tokens::RADIUS_XS))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .hover(|s| s.bg(hsla(t.hover)))
        .child(label);
    div().flex_none().child(pressable(id, word, tokens::RADIUS_XS, press))
}

/// The room of the line under the button while it says nothing.
fn quiet_line() -> Div {
    div().flex_none().h(px(LINE))
}
