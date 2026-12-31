//! What goes to a remote and comes from it beside the one button ([`super::next`]): the line's ⟳, the
//! menu's fetch, pull and push, the push that takes something away there, and the look for news that
//! the tab takes by itself. What git does for each is [`trunkr_git::remote`].

use std::time::SystemTime;

use gpui::{Context, Render, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::BRANCH_MOVED;
use trunkr_git::news::{Pace, is_metered};
use trunkr_git::remote::{Apart, Ended, Overwrites, Pushed, Standing, There};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_git::steps::{Join, Order};
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, MenuItem, chrome, cut_text, hsla, mono_ms};

use super::next::Until;
use super::{GitPanel, Job, Open, Shows};
use crate::icons;
use crate::workspace::{Message, git_on, say};

/// A detached HEAD, or a branch nothing was committed on yet.
const NO_BRANCH: &str = "No branch with commits here";
const NO_REMOTE: &str = "This repository has no remote";
pub(super) const PULL_FIRST: &str = "The remote has new commits. Pull first";

/// When a repository's remote was asked last, and is asked next.
#[derive(Default)]
pub(super) struct News {
    pace: Pace,
    /// When it answered last.
    heard: Option<SystemTime>,
    /// Ends the question that runs.
    pub(super) watch: Watch,
}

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

pub(super) fn commits(n: u32) -> String {
    if n == 1 { "1 commit".into() } else { format!("{n} commits") }
}

/// "2 here, 3 on origin/main".
pub(super) fn both_sides(apart: Apart, there: &str) -> String {
    format!("{} here, {} on {there}", apart.ahead, apart.behind)
}

/// What a fetch brought, for a branch that stands as `now` after it. It brings the other branches too:
/// what is said names this one.
fn fetched(now: &Standing) -> String {
    if now.removed {
        return "Fetched. This branch is gone from the remote".into();
    }
    let there = now.pull_from().filter(|there| there.remote.is_some());
    match there.and_then(|there| Some((there.apart?.behind, visible_name(there.shown())))) {
        Some((0, there)) => format!("Nothing new on {there}"),
        Some((n, there)) => format!("{} new on {there}", commits(n)),
        None => match now.fetch_from() {
            Some(remote) => format!("Fetched {}", visible_name(remote)),
            None => "Fetched".into(),
        },
    }
}

impl GitPanel {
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
        let branch = open.standing.branch.clone();
        let watch = Watch::default();
        // What is new there may be a check or a review alone.
        self.pulls.update(cx, |pulls, cx| pulls.refresh(cx));
        let job = Job::watched(Shows::Line, "Fetching\u{2026}", &watch);
        let work = move |git: &Git, at: &RepoAt| -> Result<String, String> {
            git.fetch(at, from.as_deref(), &watch)?;
            Ok(git.standing(at, branch.as_deref()).map_or("Fetched".into(), |now| fetched(&now)))
        };
        self.run(
            at.clone(),
            job,
            window,
            cx,
            work,
            move |this, done, here, window, cx| match done {
                Ok(said) => {
                    this.heard_from(&at);
                    this.worked("Fetch", said, here, window, cx)
                }
                Err(why) => {
                    let until = this.until_answered(&why);
                    this.failed_until(until, "Fetch", why, here, window, cx)
                }
            },
        );
    }

    /// The remote of `at` answered just now.
    pub(super) fn heard_from(&mut self, at: &RepoAt) {
        let news = self.news.entry(at.repository()).or_default();
        news.pace.heard(mono_ms());
        news.heard = Some(SystemTime::now());
    }

    /// Two of them at once would be in each other's way, and what the user asked for goes first.
    pub(super) fn stop_news(&self, at: &RepoAt) {
        if let Some(news) = self.news.get(&at.repository()) {
            news.watch.cancel();
        }
    }

    /// When something was fetched last, by whomever.
    pub(super) fn fetched(&self, open: &Open) -> Option<SystemTime> {
        let heard = self.news.get(&open.at.repository()).and_then(|news| news.heard);
        open.fetched.max(heard)
    }

    /// Asks the remote what is new, when that is due and somebody looks. Without a word: a failure is
    /// said by nobody, and no login comes up for it.
    pub(super) fn look_for_news(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open().filter(|open| open.at.disk == Disk::Here) else { return };
        if !(self.in_panel && self.front) || self.job().is_some() {
            return;
        }
        let Some(remote) = open.standing.fetch_from().map(str::to_owned) else { return };
        let ago = self.fetched(open).and_then(|at| at.elapsed().ok());
        let (at, now) = (open.at.clone(), mono_ms());
        let came = std::mem::take(&mut self.came);
        let news = self.news.entry(at.repository()).or_default();
        if came {
            news.pace.show(now, ago);
        }
        if !news.pace.due(now) {
            return;
        }
        news.watch = Watch::default();
        let (git, on, watch) = (git_on(&at.disk, cx), at.clone(), news.watch.clone());
        let ask = cx.background_executor().spawn(async move {
            // What this PC is connected through is not a test's business.
            let metered = !cfg!(test) && is_metered();
            !metered && git.fetch_quietly(&on, &remote, &watch).is_ok()
        });
        let asked = news.watch.clone();
        cx.spawn(async move |this, cx| {
            let heard = ask.await;
            let _ = this.update(cx, |this, cx| {
                let news = this.news.entry(at.repository()).or_default();
                match !heard && asked.cancelled() {
                    true => news.pace.called_off(),
                    false => news.pace.done(mono_ms(), heard),
                }
                if heard {
                    news.heard = Some(SystemTime::now());
                    if this.is_at(&at) {
                        this.look_again(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        match why_not_pull(&open.standing) {
            Some(why) => self.tell(Err(why), window, cx),
            None => {
                let order = Order { pull: true, ..Order::default() };
                self.begin(order, Join::AsSet, None, window, cx)
            }
        }
    }

    /// Pushes the branch where it goes, and makes it there if it is not.
    pub(super) fn push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(standing) = self.open().map(|open| &open.standing) else { return };
        let why_not = match &standing.target {
            None if standing.branch.is_some() && !standing.has_remote() => Some(NO_REMOTE),
            _ => why_not_push(standing),
        };
        match why_not {
            Some(why) => self.tell(Err(why), window, cx),
            None => {
                let order = Order { push: true, ..Order::default() };
                self.begin(order, Join::AsSet, None, window, cx)
            }
        }
    }

    /// The remotes to choose from where nothing says which one `order` pushes to.
    pub(super) fn remote_items(&self, order: Order, cx: &Context<Self>) -> Vec<MenuItem> {
        let Some(open) = self.open() else { return Vec::new() };
        let Some(branch) = &open.standing.branch else { return Vec::new() };
        let item = |remote: &String| {
            let (this, to) = (cx.weak_entity(), There::new(remote, branch));
            let (at, branch) = (open.at.clone(), branch.clone());
            let item = MenuItem::item(visible_name(remote), move |window, cx| {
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
                    this.begin(order, Join::AsSet, Some(to), window, cx)
                });
            });
            item.icon(icons::UP)
        };
        open.standing.remotes.iter().map(item).collect()
    }

    /// Says how a step of a merge, a rebase or a pick ended. One that stopped at a conflict shows in
    /// the bar.
    pub(super) fn ended(
        &mut self,
        what: &'static str,
        said: &'static str,
        done: Result<Ended, String>,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match done {
            Ok(Ended::Done) => self.worked(what, said, here, window, cx),
            Ok(Ended::Stopped(None)) if here && self.in_panel => {}
            Ok(Ended::Stopped(None)) => {
                say(window, cx, Message::failed(what, "It stopped at a conflict"))
            }
            Ok(Ended::Stopped(Some(why))) | Err(why) => self.failed(what, why, here, window, cx),
        }
    }

    /// Asks before a push takes commits away from the remote, with what these are.
    pub(super) fn ask_force(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            let (panel, upstream) = (cx.weak_entity(), standing.set_upstream);
            this.ask(ask, window, cx, move |yes, window, cx| {
                let _ = panel.update(cx, |this, cx| {
                    if yes && this.epoch == epoch {
                        this.force_push(branch, to, upstream, lost, window, cx);
                    }
                });
            });
        });
    }

    fn force_push(
        &mut self,
        branch: String,
        to: There,
        set_upstream: bool,
        lost: Overwrites,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.may_change(window, cx) else { return };
        let watch = Watch::default();
        let job = Job::watched(Shows::Button, "Pushing\u{2026}", &watch);
        let there = visible_name(to.shown());
        let work = move |git: &Git, at: &RepoAt| {
            git.force_push(at, &branch, &to, set_upstream, &lost, &watch)
        };
        self.run(at.clone(), job, window, cx, work, move |this, done, here, window, cx| {
            let said = match done {
                Ok(Pushed::Sent) => format!("{there} is as it is here now"),
                Ok(Pushed::UpToDate) => "It is there already".into(),
                Err(why) => {
                    let until = Until::Level;
                    return this.failed_until(until, "Force push", why, here, window, cx);
                }
            };
            this.heard_from(&at);
            this.worked("Force push", said, here, window, cx)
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
    fn a_fetch_says_what_it_brought() {
        assert_eq!(fetched(&at(1, 0)), "Nothing new on origin/feat/login");
        assert_eq!(fetched(&at(0, 1)), "1 commit new on origin/feat/login");
        assert_eq!(fetched(&at(4, 3)), "3 commits new on origin/feat/login");
        // Of a branch that is not there nobody can say whether that is all.
        assert_eq!(fetched(&Standing::default()), "Fetched");
        let mut new = Standing { target: Some(There::new("origin", "x")), ..at(0, 0) };
        new.upstream = None;
        assert_eq!(fetched(&new), "Fetched origin");
        let gone = Standing { removed: true, ..new };
        assert_eq!(fetched(&gone), "Fetched. This branch is gone from the remote");
    }

    #[test]
    fn the_question_counts_what_goes() {
        assert_eq!(lost_line(1), "1 commit there is not in your branch.");
        assert_eq!(lost_line(3), "3 commits there are not in your branch.");
    }
}
