//! What goes to a remote and comes from it: the button that says what is next once everything is
//! committed, and fetch, pull and push behind it, the line's ⟳ and the menu. What git does for each
//! is [`trunkr_git::remote`].
//!
//! A pull is two jobs: the network, which the user can end, and what it takes in, which is never cut
//! off half way. Where both sides have commits it does nothing but ask.

use gpui::{Context, Div, Render, Window, div, point, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::BRANCH_MOVED;
use trunkr_git::remote::{Apart, Ended, Overwrites, Pulled, Pushed, Standing, Step, There};
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, RepoAt};
use trunkr_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, MenuFamily, MenuItem, Pressed, Size,
    Tip, chrome, cut_text, hsla, menu_anchor, mono_ms, open_dialog, open_dropdown,
};

use super::changes::Later;
use super::{GitPanel, Job, Open, Shows};
use crate::workspace::{Message, say};

/// A detached HEAD, or a branch nothing was committed on yet.
const NO_BRANCH: &str = "No branch with commits here";
const NO_REMOTE: &str = "This repository has no remote";
const PULL_FIRST: &str = "The remote has new commits. Pull first";
const NOT_CLEAN: &str = "Commit or stash your changes first";

/// Why there is nothing a pull could take in, as far as the last fetch says.
pub(super) fn why_not_pull(standing: &Standing) -> Option<&'static str> {
    match standing.pull_from() {
        _ if standing.branch.is_none() => Some(NO_BRANCH),
        None => Some("This branch is not on the remote yet"),
        Some(_) => None,
    }
}

/// Why a push would do nothing.
pub(super) fn why_not_push(standing: &Standing) -> Option<&'static str> {
    let apart = standing.target.as_ref().and_then(|target| target.apart);
    match apart {
        _ if standing.branch.is_none() => Some(NO_BRANCH),
        Some(Apart { ahead: 0, .. }) => Some("Nothing to push"),
        Some(Apart { behind: 1.., .. }) => Some(PULL_FIRST),
        _ => None,
    }
}

/// Why a push has nothing to force.
pub(super) fn why_not_force(standing: &Standing) -> Option<&'static str> {
    let apart = standing.target.as_ref().and_then(|target| target.apart);
    match apart {
        _ if standing.branch.is_none() => Some(NO_BRANCH),
        Some(Apart { behind: 1.., .. }) => None,
        _ => Some("There is nothing to overwrite"),
    }
}

fn commits(n: u32) -> String {
    if n == 1 { "1 commit".into() } else { format!("{n} commits") }
}

/// The button's word, and what it says on hover.
fn next_label(step: Step, standing: &Standing) -> (String, String) {
    let name = |there: Option<&There>| visible_name(there.map_or("", There::shown));
    let target = name(standing.target.as_ref());
    match step {
        Step::Publish if standing.target.is_none() => {
            ("Publish branch\u{2026}".into(), "Choose the remote".into())
        }
        Step::Publish => ("Publish branch".into(), format!("Push it as {target}")),
        Step::Pull(n) => {
            (format!("Pull {n}"), format!("{} on {}", commits(n), name(standing.pull_from())))
        }
        Step::Push(n) => (format!("Push {n}"), format!("{} to {target}", commits(n))),
        Step::Sync(apart) => ("Sync\u{2026}".into(), both_sides(apart, &target)),
    }
}

/// What waits for the button, over it where it stands alone.
fn waiting(step: Step, standing: &Standing) -> Option<String> {
    match step {
        Step::Publish if standing.unpublished > 0 => {
            Some(format!("{} not published yet", commits(standing.unpublished)))
        }
        Step::Publish => Some("This branch is not published yet".into()),
        Step::Push(n) => Some(format!("{} not pushed yet", commits(n))),
        Step::Pull(_) | Step::Sync(_) => None,
    }
}

/// "2 here, 3 on origin/main".
fn both_sides(apart: Apart, there: &str) -> String {
    format!("{} here, {} on {there}", apart.ahead, apart.behind)
}

/// How the commits of both sides come together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Join {
    Merge,
    Rebase,
}

impl GitPanel {
    /// The button for what is next with the branch, and Cancel while that runs. `first`: nothing
    /// comes before it.
    pub(super) fn render_next(
        &self,
        open: &Open,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let running = self.job().filter(|job| job.shows == Shows::Next);
        let step = open.standing.next_step().filter(|_| open.in_the_way().is_none());
        let (label, tip) = match (running, step) {
            (Some(job), _) => (job.says.to_owned(), None),
            (None, Some(step)) => {
                let (label, tip) = next_label(step, &open.standing);
                (label, Some(tip))
            }
            (None, None) => return None,
        };
        let primary = first && running.is_none();
        let button = Button::new("git-next", label)
            .variant(if primary { ButtonVariant::Primary } else { ButtonVariant::Standard })
            .size(Size::Compact)
            .busy(running.is_some())
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.do_next(window, cx)));
        let button = div().relative().child(button).child(menu_anchor(Align::Left));
        let button = match tip {
            Some(tip) => Tip::new("git-next-tip", tip, button).into_any_element(),
            None => button.into_any_element(),
        };
        let cancel = running.and_then(|job| job.watch.clone()).map(|watch| {
            Button::new("git-next-cancel", "Cancel")
                .variant(ButtonVariant::Ghost)
                .size(Size::Compact)
                .on_press(move |_, _, _| watch.cancel())
        });
        let both = div().flex().items_center().gap(px(tokens::SPACE_XS));
        Some(both.child(button).children(cancel))
    }

    /// The same where there is nothing to commit, under what waits for it, and beside it what the
    /// commit just made says.
    pub(super) fn render_next_alone(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (next, said) = (self.render_next(open, true, cx), self.render_said(t));
        if next.is_none() && said.is_none() {
            return None;
        }
        let waits = open.standing.next_step().and_then(|step| waiting(step, &open.standing));
        let waits = waits.map(|line| {
            let line = cut_text("git-waits", line).max_w_full();
            line.text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim))
        });
        let all = super::keeps_keys(div()).flex().flex_col().flex_none().items_start();
        let all = all.gap(px(tokens::SPACE_SM)).px(px(tokens::SPACE_MD)).pb(px(tokens::SPACE_SM));
        let row = div().flex().max_w_full().items_center().gap(px(tokens::SPACE_SM));
        Some(all.children(waits).child(row.children(next).children(said)))
    }

    fn do_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        match open.standing.next_step() {
            Some(Step::Publish | Step::Push(_)) => self.push(Shows::Next, window, cx),
            Some(Step::Pull(_)) => self.pull(Shows::Next, window, cx),
            Some(Step::Sync(_)) => {
                let items = self.sync_items(cx);
                open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
            }
            None => {}
        }
    }

    /// ⟳ and Fetch: what is new at the remote.
    pub(super) fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        let Some(open) = self.open() else { return };
        if !open.standing.has_remote() {
            return self.tell(Err(NO_REMOTE), window, cx);
        }
        let from = open.standing.fetch_from().map(str::to_owned);
        let (watch, began) = (Watch::default(), mono_ms());
        // What is new there may be a check or a review alone.
        self.pulls.update(cx, |pulls, cx| pulls.refresh(cx));
        let job = Job::watched(Shows::Line, "Fetching\u{2026}", &watch);
        let work = move |git: &Git, at: &RepoAt| git.fetch(at, from.as_deref(), &watch);
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(()) => this.worked("Fetch", "Fetched", began, here, window, cx),
            Err(why) => this.failed("Fetch", why, here, window, cx),
        });
    }

    pub(super) fn pull(&mut self, shows: Shows, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        let Some(standing) = self.open().map(|open| open.standing.clone()) else { return };
        if let Some(why) = why_not_pull(&standing) {
            return self.tell(Err(why), window, cx);
        }
        let (Some(from), Some(branch)) = (standing.pull_from().cloned(), standing.branch) else {
            return;
        };
        let (watch, began) = (Watch::default(), mono_ms());
        let job = Job::watched(shows, "Pulling\u{2026}", &watch);
        let remote = from.remote.clone();
        // A local branch it follows is up to date by itself.
        let work = move |git: &Git, at: &RepoAt| match &remote {
            Some(remote) => git.fetch(at, Some(remote), &watch),
            None => Ok(()),
        };
        let key = at.key();
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(()) => {
                let next = Later::Do(Box::new(move |this, at, window, cx| {
                    this.take_in(at, shows, branch, from, began, window, cx)
                }));
                // Before what was pressed meanwhile.
                if let Some(busy) = this.busy.get_mut(&key) {
                    busy.waits.push_front(next);
                }
            }
            Err(why) => this.failed("Pull", why, here, window, cx),
        });
    }

    /// The second half of a pull: what the fetch brought goes into the branch.
    #[allow(clippy::too_many_arguments)]
    fn take_in(
        &mut self,
        at: RepoAt,
        shows: Shows,
        branch: String,
        from: There,
        began: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (own, full) = (branch.clone(), from.full.clone());
        let work = move |git: &Git, at: &RepoAt| git.pull(at, &own, &full);
        let job = Job::new(shows, "Pulling\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(Pulled::UpToDate) => {
                this.worked("Pull", "Already up to date", began, here, window, cx)
            }
            Ok(Pulled::New(n)) => {
                let said = format!("Pulled {}", commits(n));
                this.worked("Pull", &said, began, here, window, cx)
            }
            Ok(Pulled::Apart(apart)) if here && this.in_panel => {
                this.ask_join(branch, from, apart, window, cx)
            }
            Ok(Pulled::Apart(_)) => {
                this.failed("Pull", "Both sides have new commits".into(), here, window, cx)
            }
            Err(why) => this.failed("Pull", why, here, window, cx),
        });
    }

    /// Both sides have commits: which way they come together.
    fn ask_join(
        &mut self,
        branch: String,
        from: There,
        apart: Apart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open() else { return };
        let mut body = format!("{}.", both_sides(apart, &visible_name(from.shown())));
        if self.agent_works(&open.at, cx) {
            body.push_str(" An agent is working here.");
        }
        let mut choices = vec![Choice::new("Cancel", ChoiceKind::Normal, None)];
        if open.has_changes() {
            body.push_str(" To rebase, commit or stash your changes first.");
        } else {
            choices.push(Choice::new("Rebase", ChoiceKind::Normal, Some(Join::Rebase)));
        }
        choices.push(Choice::new("Merge", ChoiceKind::Primary, Some(Join::Merge)));
        let mut ask = DialogOptions::new("Both sides have new commits", choices);
        ask.body = Some(body.into());
        // It comes once the server answered: an Enter by then is meant for something else.
        ask.guarded = true;
        let (this, epoch) = (cx.weak_entity(), self.epoch);
        open_dialog(window, cx, ask, move |how, window, cx| {
            let Some(how) = how else { return };
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.join(how, branch, from, window, cx);
                }
            });
        });
    }

    fn join(
        &mut self,
        how: Join,
        branch: String,
        from: There,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.may_change(window, cx) else { return };
        let (what, says, said) = match how {
            Join::Merge => ("Merge", "Merging\u{2026}", "Merged"),
            Join::Rebase => ("Rebase", "Rebasing\u{2026}", "Rebased"),
        };
        let began = mono_ms();
        let work = move |git: &Git, at: &RepoAt| match how {
            Join::Merge => git.merge(at, &branch, &from.full),
            Join::Rebase => git.rebase(at, &branch, &from.full),
        };
        let job = Job::new(Shows::Next, says);
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            this.ended(what, said, done, began, here, window, cx)
        });
    }

    /// Says how a merge, a rebase or a step of one ended. One that stopped at a conflict shows in the
    /// bar.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ended(
        &mut self,
        what: &'static str,
        said: &str,
        done: Result<Ended, String>,
        began: u64,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match done {
            Ok(Ended::Done) => self.worked(what, said, began, here, window, cx),
            Ok(Ended::Stopped(None)) if here && self.in_panel => {}
            Ok(Ended::Stopped(None)) => {
                say(window, cx, Message::failed(what, "It stopped at a conflict"))
            }
            Ok(Ended::Stopped(Some(why))) | Err(why) => self.failed(what, why, here, window, cx),
        }
    }

    /// What "Sync…" offers.
    fn sync_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(open) = self.open() else { return Vec::new() };
        let Some((branch, from)) = open.standing.branch.clone().zip(open.standing.target.clone())
        else {
            return Vec::new();
        };
        let at = open.at.clone();
        let item = |label: &'static str, how: Join, what: &'static str, yes: &'static str| {
            let (this, at) = (cx.weak_entity(), at.clone());
            let (branch, from) = (branch.clone(), from.clone());
            MenuItem::item(label, move |window, cx| {
                let (branch, from) = (branch.clone(), from.clone());
                let _ = this.update(cx, |this, cx| {
                    if !this.still_at(&at, window, cx) {
                        return;
                    }
                    this.past_agent(&at, what, yes, window, cx, move |this, window, cx| {
                        this.join(how, branch, from, window, cx)
                    })
                });
            })
        };
        let merge =
            item("Merge theirs in", Join::Merge, "Merging changes its files.", "Merge anyway");
        let rebase =
            item("Rebase mine", Join::Rebase, "Rebasing changes its files.", "Rebase anyway");
        let rebase = if open.has_changes() { rebase.disabled().tip(NOT_CLEAN) } else { rebase };
        let this = cx.weak_entity();
        let force = MenuItem::item("Force push\u{2026}", move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.ask_force(Shows::Next, window, cx)
                }
            });
        });
        vec![merge, rebase, MenuItem::Separator, force]
    }

    /// Pushes the branch where it goes, and makes it there if it is not.
    pub(super) fn push(&mut self, shows: Shows, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_change(window, cx).is_none() {
            return;
        }
        let Some(standing) = self.open().map(|open| open.standing.clone()) else { return };
        let why_not = match &standing.target {
            None if standing.branch.is_some() && !standing.has_remote() => Some(NO_REMOTE),
            _ => why_not_push(&standing),
        };
        if let Some(why) = why_not {
            return self.tell(Err(why), window, cx);
        }
        if let Some(target) = standing.target {
            return self.push_to(target, standing.set_upstream, shows, window, cx);
        }
        // Several remotes, and nothing says which.
        let name = self.name_at.get();
        let at = match shows {
            Shows::Next => window.mouse_position(),
            _ => point(name.left(), name.bottom()),
        };
        let items = self.remote_items(&standing, shows, cx);
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// "Push to ▸" in the menu, where nothing says which remote.
    pub(super) fn push_to_menu(&self, standing: &Standing, cx: &mut Context<Self>) -> MenuItem {
        MenuItem::submenu("Push to", self.remote_items(standing, Shows::Line, cx))
    }

    fn remote_items(
        &self,
        standing: &Standing,
        shows: Shows,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let (Some(at), Some(branch)) = (self.checkout(), &standing.branch) else {
            return Vec::new();
        };
        let item = |remote: &String| {
            let (this, to) = (cx.weak_entity(), There::new(remote, branch));
            let (at, branch) = (at.clone(), branch.clone());
            MenuItem::item(visible_name(remote), move |window, cx| {
                let to = to.clone();
                let _ = this.update(cx, |this, cx| {
                    if !this.still_at(&at, window, cx) {
                        return;
                    }
                    // Another one would go there under this one's name.
                    let now = this.open().and_then(|open| open.standing.branch.as_ref());
                    if now != Some(&branch) {
                        return this.tell(Err(BRANCH_MOVED), window, cx);
                    }
                    this.push_to(to, true, shows, window, cx)
                });
            })
        };
        standing.remotes.iter().map(item).collect()
    }

    fn push_to(
        &mut self,
        to: There,
        set_upstream: bool,
        shows: Shows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.may_change(window, cx) else { return };
        let Some(branch) = self.open().and_then(|open| open.standing.branch.clone()) else {
            return self.tell(Err(NO_BRANCH), window, cx);
        };
        let (says, said) = match to.apart {
            None => ("Publishing\u{2026}", "Published"),
            Some(_) => ("Pushing\u{2026}", "Pushed"),
        };
        let (watch, began) = (Watch::default(), mono_ms());
        let job = Job::watched(shows, says, &watch);
        let work = move |git: &Git, at: &RepoAt| git.push(at, &branch, &to, set_upstream, &watch);
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            this.pushed(said, done, began, here, window, cx)
        });
    }

    fn pushed(
        &mut self,
        said: &str,
        done: Result<Pushed, String>,
        began: u64,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let said = match done {
            Ok(Pushed::Sent) => said,
            Ok(Pushed::UpToDate) => "It is there already",
            Err(why) => return self.failed("Push", why, here, window, cx),
        };
        self.worked("Push", said, began, here, window, cx);
    }

    /// Asks before a push takes commits away from the remote, with what these are.
    pub(super) fn ask_force(&mut self, shows: Shows, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        let Some(standing) = self.open().map(|open| open.standing.clone()) else { return };
        if let Some(why) = why_not_force(&standing) {
            return self.tell(Err(why), window, cx);
        }
        let (Some(branch), Some(to)) = (standing.branch, standing.target) else { return };
        let (watch, epoch) = (Watch::default(), self.epoch);
        // Over the network where nothing here says which branch is the remote's default.
        let job = Job::watched(Shows::Late, "Looking\u{2026}", &watch);
        let work = {
            let (branch, to) = (branch.clone(), to.clone());
            move |git: &Git, at: &RepoAt| git.overwrites(at, &branch, &to, &watch)
        };
        self.run(at, job, window, cx, work, move |this, lost, _, window, cx| {
            if this.epoch != epoch {
                return;
            }
            let lost = match lost {
                Ok(lost) => lost,
                Err(why) => return this.failed("Force push", why, true, window, cx),
            };
            let choices = vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Overwrite", ChoiceKind::Danger, true),
            ];
            let title = format!("Overwrite {}?", visible_name(to.shown()));
            let mut ask = DialogOptions::new(title, choices);
            ask.body = Some(lost_line(lost.commits).into());
            ask.content = Some(cx.new(|_| Lost(lost.clone())).into());
            let (this, upstream) = (cx.weak_entity(), standing.set_upstream);
            open_dialog(window, cx, ask, move |yes, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if yes && this.epoch == epoch {
                        this.force_push(branch, to, upstream, lost, shows, window, cx);
                    }
                });
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn force_push(
        &mut self,
        branch: String,
        to: There,
        set_upstream: bool,
        lost: Overwrites,
        shows: Shows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.may_change(window, cx) else { return };
        let (watch, began) = (Watch::default(), mono_ms());
        let job = Job::watched(shows, "Pushing\u{2026}", &watch);
        let work = move |git: &Git, at: &RepoAt| {
            git.force_push(at, &branch, &to, set_upstream, &lost, &watch)
        };
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            this.pushed("Pushed", done, began, here, window, cx)
        });
    }
}

fn lost_line(n: u32) -> String {
    let are = if n == 1 { "is" } else { "are" };
    format!("{} there {are} not in your branch.", commits(n))
}

/// The commits a forced push takes away, by their subjects.
struct Lost(Overwrites);

impl Render for Lost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let Overwrites { commits, subjects, .. } = &self.0;
        let more = (*commits as usize).saturating_sub(subjects.len());
        let row = |(at, subject): (usize, &String)| {
            cut_text(("git-lost", at), visible_name(subject)).max_w_full()
        };
        let more = (more > 0)
            .then(|| div().text_color(hsla(t.text_faint)).child(format!("and {more} more")));
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .mb(px(tokens::SPACE_LG))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .children(subjects.iter().enumerate().map(row))
            .children(more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ahead: u32, behind: u32) -> Standing {
        let target =
            There { apart: Some(Apart { ahead, behind }), ..There::new("origin", "feat/login") };
        Standing {
            branch: Some("feat/login".into()),
            upstream: Some(target.clone()),
            target: Some(target),
            ..Standing::default()
        }
    }

    #[test]
    fn the_button_says_what_is_next() {
        let says = |standing: &Standing| {
            standing.next_step().map(|step| next_label(step, standing)).unwrap_or_default()
        };
        let said = |label: &str, tip: &str| (label.to_owned(), tip.to_owned());
        assert_eq!(says(&at(2, 0)), said("Push 2", "2 commits to origin/feat/login"));
        assert_eq!(says(&at(0, 1)), said("Pull 1", "1 commit on origin/feat/login"));
        let both = said("Sync\u{2026}", "2 here, 3 on origin/feat/login");
        assert_eq!(says(&at(2, 3)), both);
        assert_eq!(says(&at(0, 0)), said("", ""));
        let new = Standing {
            target: Some(There::new("origin", "feat/login")),
            upstream: None,
            ..at(0, 0)
        };
        assert_eq!(says(&new), said("Publish branch", "Push it as origin/feat/login"));
        let several = Standing { remotes: vec!["one".into(), "two".into()], target: None, ..new };
        assert_eq!(says(&several), said("Publish branch\u{2026}", "Choose the remote"));
    }

    #[test]
    fn a_step_with_nothing_to_do_says_why() {
        let why = |s: &Standing| (why_not_pull(s), why_not_push(s), why_not_force(s));
        let nothing = Some("There is nothing to overwrite");
        assert_eq!(why(&at(2, 0)), (None, None, nothing));
        assert_eq!(why(&at(0, 2)), (None, Some("Nothing to push"), None));
        assert_eq!(why(&at(1, 2)), (None, Some(PULL_FIRST), None));
        let detached = Standing { remotes: vec!["origin".into()], ..Standing::default() };
        assert_eq!(why(&detached), (Some(NO_BRANCH), Some(NO_BRANCH), Some(NO_BRANCH)));
        let new = Standing {
            branch: Some("x".into()),
            target: Some(There::new("origin", "x")),
            ..Standing::default()
        };
        assert_eq!(why(&new), (Some("This branch is not on the remote yet"), None, nothing));
    }

    #[test]
    fn the_question_counts_what_goes() {
        assert_eq!(lost_line(1), "1 commit there is not in your branch.");
        assert_eq!(lost_line(3), "3 commits there are not in your branch.");
    }
}
