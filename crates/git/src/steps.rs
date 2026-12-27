//! The one button: what is next in a checkout, what a press of it does, and doing that, one step
//! after the other up to the first that fails.
//!
//! Which steps there are follows from what is ticked, where the branch stands and what is known of
//! its pull request ([`next`]). What was pressed is worked out before the first of them runs
//! ([`Plan`]): an agent that switches the branch meanwhile gets nothing pushed or merged for it.

use trunkr_core::sftp::visible_name;

use crate::changes::{BRANCH_MOVED, INDEX_MOVED};
use crate::operation::Kind;
use crate::remote::{Apart, Ended, PULL_FIRST, Pulled, Pushed, Standing, Step, There};
use crate::run::{Call, LOCAL, Watch};
use crate::service::{Git, RepoAt};
use crate::ticks::Ticked;

/// What a press does behind the commit: what the user chose last in this repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum After {
    Nothing,
    #[default]
    Push,
    PullRequest,
}

impl After {
    const NAMES: [(After, &'static str); 3] =
        [(After::Nothing, "commit"), (After::Push, "push"), (After::PullRequest, "pull request")];

    pub fn name(self) -> &'static str {
        After::NAMES.iter().find(|(after, _)| *after == self).map_or("", |(_, name)| name)
    }

    pub fn from_name(name: &str) -> Option<After> {
        After::NAMES.iter().find(|(_, own)| *own == name).map(|(after, _)| *after)
    }
}

/// What is known of the pull request of the branch checked out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pull {
    /// Nobody asked yet, or there was no answer.
    #[default]
    Unknown,
    /// It can have none: it is not at GitHub.
    Never,
    /// It is the branch the others are taken into.
    Default,
    /// It has none.
    Possible,
    Open(u64),
    Merged(u64),
}

/// All the button goes by.
#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    /// How many files are ticked, of how many.
    pub ticked: usize,
    pub files: usize,
    pub conflicts: usize,
    pub operation: Option<Kind>,
    pub amend: bool,
    pub after: After,
    pub standing: &'a Standing,
    pub pull: Pull,
    /// There is a commit at all.
    pub begun: bool,
}

/// The steps of one press, in this order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Order {
    /// A new branch for it, whose name the user is asked for.
    pub branch: bool,
    pub commit: bool,
    pub pull: bool,
    pub push: bool,
    /// Leads to a new pull request.
    pub pull_request: bool,
}

/// The button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Do {
        label: String,
        order: Order,
    },
    /// The remote has what was replaced here since: a push has to take that away, after a question.
    Overwrite,
    /// The pull request is there: a quiet button to it.
    Pull(u64, &'static str),
    /// There is nothing to do, or something else comes first.
    Say(&'static str),
}

const ALL_COMMITTED: &str = "Everything is committed";
const ALL_PUSHED: &str = "Everything is pushed";

/// Whether `line`, one of [`Next::Say`], says that all is done.
pub fn is_done(line: &str) -> bool {
    [ALL_COMMITTED, ALL_PUSHED].contains(&line)
}

/// "1 file", "3 files".
fn of(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{} {one}s", grouped(n)) }
}

/// "1,234".
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut said = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            said.push(',');
        }
        said.push(digit);
    }
    said
}

impl Scene<'_> {
    fn apart(&self) -> Option<Apart> {
        self.standing.target.as_ref()?.apart
    }

    /// Whether anything can be pushed from here: a branch, and a remote it goes to. Not where it was
    /// taken in there and is gone since: a push would only bring it back. Nor where it has to take
    /// something away there first.
    pub fn can_push(&self) -> bool {
        let standing = self.standing;
        let there = standing.target.is_some() && !standing.removed && !standing.replaced;
        standing.branch.is_some() && there
    }

    /// Whether this is the branch everybody's work goes to. A pull request takes a branch of its own
    /// there, and nothing of it is pushed to this one.
    pub fn on_default(&self) -> bool {
        self.standing.default || self.pull == Pull::Default
    }

    /// Whether a pull request can come of it, as far as is known.
    pub fn can_open_pull(&self) -> bool {
        self.can_push() && matches!(self.pull, Pull::Possible | Pull::Unknown | Pull::Default)
    }

    /// What was chosen last, as far as it can be done here.
    pub fn after(&self) -> After {
        match self.after {
            _ if !self.can_push() => After::Nothing,
            After::PullRequest if !self.can_open_pull() => After::Push,
            after => after,
        }
    }

    /// The steps behind a commit when `after` is what comes then.
    pub fn commit_and(&self, after: After) -> Order {
        let push = after != After::Nothing;
        let pull_request = after == After::PullRequest;
        let branch = pull_request && self.on_default();
        let pull = push && !branch && self.apart().is_some_and(|apart| apart.behind > 0);
        Order { branch, commit: true, pull, push, pull_request }
    }

    /// What the button says of a commit with `after` behind it.
    fn commit_label(&self, after: After) -> String {
        let merge = self.operation == Some(Kind::Merge);
        let what =
            if merge { "Commit merge".into() } else { format!("Commit {}", grouped(self.ticked)) };
        let (behind, there) = self.apart().map_or((false, false), |apart| (apart.behind > 0, true));
        match after {
            After::Nothing if merge => what,
            After::Nothing => format!("Commit {}", of(self.ticked, "file")),
            After::PullRequest if self.on_default() => format!("{what} to a new branch"),
            After::PullRequest => format!("{what}, push, pull request"),
            After::Push if behind => format!("{what} and sync"),
            After::Push if there => format!("{what} and push"),
            After::Push => format!("{what} and publish"),
        }
    }
}

/// What is next.
pub fn next(scene: &Scene) -> Next {
    let standing = scene.standing;
    let act = |label: &str, order: Order| Next::Do { label: label.to_owned(), order };
    let none = Order::default();
    match scene.operation {
        Some(open) if open != Kind::Merge => return Next::Say(open.finish_first()),
        _ if scene.conflicts > 0 => return Next::Say("Resolve the conflicts first"),
        _ => {}
    }
    if scene.amend {
        let label = match scene.ticked {
            0 => "Change last commit".to_owned(),
            n => format!("Add {} to last commit", of(n, "file")),
        };
        return Next::Do { label, order: Order { commit: true, ..none } };
    }
    if scene.ticked > 0 || scene.operation.is_some() {
        let after = scene.after();
        return Next::Do { label: scene.commit_label(after), order: scene.commit_and(after) };
    }
    match standing.next_step() {
        Some(Step::Publish) => return act("Publish branch", Order { push: true, ..none }),
        Some(Step::Pull(n)) => return act(&format!("Pull {n}"), Order { pull: true, ..none }),
        Some(Step::Push(n)) => return act(&format!("Push {n}"), Order { push: true, ..none }),
        Some(Step::Sync(_)) if standing.replaced => return Next::Overwrite,
        Some(Step::Sync(_)) => return act("Sync", Order { pull: true, push: true, ..none }),
        None => {}
    }
    match scene.pull {
        Pull::Possible if standing.is_pushed() && !standing.fresh => {
            return act("Open pull request", Order { pull_request: true, ..none });
        }
        Pull::Open(number) => return Next::Pull(number, "Open"),
        Pull::Merged(number) => return Next::Pull(number, "Merged"),
        _ => {}
    }
    Next::Say(match () {
        _ if scene.files > 0 => "No file is ticked",
        _ if !scene.begun => "Nothing to commit yet",
        _ if standing.branch.is_none() || !standing.has_remote() => ALL_COMMITTED,
        _ if standing.removed => "This branch is gone from the remote",
        _ if standing.fresh => "Nothing on this branch yet",
        _ => ALL_PUSHED,
    })
}

/// How the commits of both sides come together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    /// As the user's own git settings have it for a pull: a merge unless they ask for a rebase.
    #[default]
    AsSet,
    Merge,
    Rebase,
}

/// What a commit takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToCommit {
    pub message: String,
    pub shown: Ticked,
    pub amend: bool,
}

/// What was pressed, worked out: the steps with all they need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The branch is made first, from what is checked out.
    pub makes_branch: bool,
    /// The branch checked out then. The steps behind the commit need one.
    pub branch: Option<String>,
    pub commit: Option<ToCommit>,
    /// Where from.
    pub pull: Option<There>,
    pub join: Join,
    /// Where to, and whether the branch follows that from then on.
    pub push: Option<(There, bool)>,
}

impl Plan {
    /// The steps of `order` for a branch that stands as `standing`. A push without a target is left
    /// out: the user has to say where to first.
    pub fn new(order: Order, standing: &Standing, commit: Option<ToCommit>) -> Plan {
        let target = standing.target.clone().filter(|_| order.push);
        Plan {
            makes_branch: false,
            branch: standing.branch.clone(),
            commit,
            pull: standing.pull_from().filter(|_| order.pull).cloned(),
            join: Join::default(),
            push: target.map(|to| (to, standing.set_upstream)),
        }
    }

    /// The same on a branch `name` that is made for it, and goes to the remote under that name.
    pub fn on_new_branch(self, name: &str) -> Plan {
        let to = self.push.as_ref().and_then(|(to, _)| to.remote.as_deref());
        let push = to.map(|remote| (There::new(remote, name), true));
        Plan { makes_branch: true, branch: Some(name.to_owned()), pull: None, push, ..self }
    }

    /// What is left of it once its branch is there.
    pub fn branch_made(mut self) -> Plan {
        self.makes_branch = false;
        if let Some(commit) = &mut self.commit {
            // The files are as they were shown, on another branch.
            commit.shown.changes.status.branch = self.branch.clone();
        }
        self
    }

    /// The step it begins with.
    pub fn first(&self) -> Stage {
        match (&self.commit, &self.pull, &self.push) {
            _ if self.makes_branch => Stage::Branch,
            (Some(_), ..) => Stage::Commit,
            (None, Some(_), _) => Stage::Pull,
            (None, None, Some((to, _))) => Stage::of_push(to),
            (None, None, None) => Stage::Push,
        }
    }
}

/// Which step runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Branch,
    Commit,
    Pull,
    Push,
    /// A push of a branch that is not there yet.
    Publish,
}

impl Stage {
    fn of_push(to: &There) -> Stage {
        if to.apart.is_none() { Stage::Publish } else { Stage::Push }
    }

    pub fn says(self) -> &'static str {
        match self {
            Stage::Branch => "Making the branch\u{2026}",
            Stage::Commit => "Committing\u{2026}",
            Stage::Pull => "Pulling\u{2026}",
            Stage::Push => "Pushing\u{2026}",
            Stage::Publish => "Publishing\u{2026}",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub at: Stage,
    /// In one line.
    pub why: String,
    /// The other side has commits this one does not: a pull comes first.
    pub ahead: bool,
    /// The two sides met in the same lines, and that waits to be resolved now.
    pub conflicts: bool,
}

/// What came of a [`Plan`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The branch that was made for it, and is checked out now.
    pub branch: Option<String>,
    /// How many files, when a commit was made.
    pub committed: Option<usize>,
    amended: bool,
    merged: bool,
    /// [`INDEX_MOVED`], once the commit was made.
    index_moved: bool,
    /// How many commits came in.
    pub pulled: Option<u32>,
    /// How many of the user's own went out, and what the branch is called there.
    pub pushed: Option<(u32, String)>,
    published: bool,
    pub stopped: Option<Stopped>,
}

impl Report {
    /// What was done, in one line. `None`: nothing.
    pub fn done(&self) -> Option<String> {
        let done = self.steps_done();
        let done = done.or_else(|| Some(format!("{} is a new branch", self.branch.as_ref()?)));
        done.map(|done| if self.index_moved { format!("{done}. {INDEX_MOVED}") } else { done })
    }

    fn steps_done(&self) -> Option<String> {
        let committed = self.committed.map(|files| match () {
            _ if self.amended => "Changed the last commit".to_owned(),
            _ if self.merged => "Committed the merge".into(),
            _ => format!("Committed {}", of(files, "file")),
        });
        let commits = |n: u32| of(n as usize, "commit");
        let pulled = self.pulled.filter(|n| *n > 0);
        if let Some((n, to)) = &self.pushed {
            return Some(match pulled {
                _ if self.published => format!("Published {to}"),
                Some(new) => format!("Pulled {new}, pushed {n} to {to}"),
                None if *n == 0 => "It is there already".into(),
                None => format!("Pushed {} to {to}", commits(*n)),
            });
        }
        match (committed, self.pulled) {
            (Some(committed), Some(n)) if n > 0 => Some(format!("{committed}. Pulled {n}")),
            (Some(committed), _) => Some(committed),
            (None, Some(0)) if self.stopped.is_none() => Some("Already up to date".into()),
            (None, Some(0) | None) => None,
            (None, Some(n)) => Some(format!("Pulled {}", commits(n))),
        }
    }

    /// Why it stopped, behind what was done until then.
    pub fn trouble(&self) -> Option<String> {
        let stopped = self.stopped.as_ref()?;
        let why = &stopped.why;
        Some(match (self.done(), stopped.at) {
            (None, _) => why.clone(),
            (Some(done), Stage::Push | Stage::Publish) => format!("{done}. Not pushed: {why}"),
            (Some(done), _) => format!("{done}. {why}"),
        })
    }
}

impl Git {
    /// Does what `plan` says, step by step up to the first that fails. `on` hears each one as it
    /// begins.
    pub fn carry_out(&self, at: &RepoAt, plan: &Plan, watch: &Watch, on: &dyn Fn(Stage)) -> Report {
        let mut report = Report::default();
        let stop = |at: Stage, why: String| Stopped { at, why, ahead: false, conflicts: false };
        if let Err(why) = self.gate(&at.root) {
            return Report { stopped: Some(stop(plan.first(), why)), ..report };
        }
        let made;
        let plan = match plan.branch.as_ref().filter(|_| plan.makes_branch) {
            None => plan,
            Some(name) => {
                on(Stage::Branch);
                let shown = plan.commit.as_ref().map(|commit| &commit.shown.changes.status.oid);
                let done = match shown.is_some_and(|oid| self.head(at).unwrap_or_default() != *oid)
                {
                    true => Err(BRANCH_MOVED.to_owned()),
                    false => self.new_branch(at, name),
                };
                if let Err(why) = done {
                    return Report { stopped: Some(stop(Stage::Branch, why)), ..report };
                }
                report.branch = Some(visible_name(name));
                made = plan.clone().branch_made();
                &made
            }
        };
        if let Some(ToCommit { message, shown, amend }) = &plan.commit {
            on(Stage::Commit);
            report.merged =
                matches!(self.operation(at), Ok(Some(open)) if open.kind == Kind::Merge);
            match self.commit(at, message, shown, *amend, watch) {
                Ok(made) => {
                    (report.committed, report.amended) = (Some(shown.count()), *amend);
                    report.index_moved = made.index_moved;
                }
                Err(why) => return Report { stopped: Some(stop(Stage::Commit, why)), ..report },
            }
        }
        let Some(branch) = &plan.branch else { return report };
        // Counted before a pull: the commit that joins both sides is none of the user's.
        let n = plan.push.as_ref().map_or(0, |(to, _)| self.to_send(at, branch, to));
        if let Some(from) = &plan.pull {
            on(Stage::Pull);
            match self.take_in(at, branch, from, plan.join, watch) {
                Ok(n) => report.pulled = Some(n),
                Err(stopped) => return Report { stopped: Some(stopped), ..report },
            }
        }
        if let Some((to, set_upstream)) = &plan.push {
            let stage = Stage::of_push(to);
            on(stage);
            match self.push(at, branch, to, *set_upstream, watch) {
                Ok(sent) => {
                    let n = if sent == Pushed::Sent { n } else { 0 };
                    report.published = stage == Stage::Publish;
                    report.pushed = Some((n, visible_name(&to.name)));
                }
                Err(why) => {
                    let ahead = why == PULL_FIRST;
                    let there = || format!("{} has new commits", visible_name(to.shown()));
                    let why = if ahead { there() } else { why };
                    let stopped = Stopped { ahead, ..stop(stage, why) };
                    return Report { stopped: Some(stopped), ..report };
                }
            }
        }
        report
    }

    /// Fetches `from` and takes in what is new there. Where both sides have commits they come
    /// together as `join` says. Answers how many came in.
    fn take_in(
        &self,
        at: &RepoAt,
        branch: &str,
        from: &There,
        join: Join,
        watch: &Watch,
    ) -> Result<u32, Stopped> {
        let stop = |why: String| Stopped { at: Stage::Pull, why, ahead: false, conflicts: false };
        // A local branch it follows is up to date by itself.
        if let Some(remote) = &from.remote {
            self.fetch(at, Some(remote), watch).map_err(stop)?;
        }
        let apart = match self.pull(at, branch, &from.full).map_err(stop)? {
            Pulled::UpToDate => return Ok(0),
            Pulled::New(n) => return Ok(n),
            Pulled::Apart(apart) => apart,
        };
        // Both ways make commits, and a rebase that git refuses halfway stays open.
        self.who_commits(at).map_err(stop)?;
        let rebase = match join {
            Join::Merge => false,
            Join::Rebase => true,
            Join::AsSet => self.pulls_by_rebase(at, branch),
        };
        let ended = match rebase {
            true => self.rebase(at, branch, &from.full),
            false => self.merge(at, branch, &from.full),
        };
        match ended.map_err(stop)? {
            Ended::Done => Ok(apart.behind),
            Ended::Stopped(Some(why)) => Err(stop(why)),
            Ended::Stopped(None) => {
                let why = "Both sides changed the same lines".to_owned();
                Err(Stopped { conflicts: true, ..stop(why) })
            }
        }
    }

    /// Whether the user's settings have a pull of `branch` rebase.
    fn pulls_by_rebase(&self, at: &RepoAt, branch: &str) -> bool {
        let own = format!("branch.{branch}.rebase");
        let set = [own.as_str(), "pull.rebase"].into_iter().find_map(|key| {
            let out = self.run(&Call::new(&["config", "--get", key], &at.root, &LOCAL)).ok()?;
            (out.code == 0).then(|| out.stdout.trim().to_lowercase())
        });
        // `true`, but also `merges` and `interactive`.
        set.is_some_and(|set| !["false", "no", "off", "0", ""].contains(&&*set))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str, apart: Option<(u32, u32)>) -> Standing {
        let there = There {
            apart: apart.map(|(ahead, behind)| Apart { ahead, behind }),
            ..There::new("origin", name)
        };
        Standing {
            branch: Some(name.into()),
            upstream: Some(there.clone()).filter(|there| there.apart.is_some()),
            target: Some(there),
            ..Standing::default()
        }
    }

    fn scene(standing: &Standing) -> Scene<'_> {
        Scene {
            ticked: 0,
            files: 0,
            conflicts: 0,
            operation: None,
            amend: false,
            after: After::Push,
            standing,
            pull: Pull::Unknown,
            begun: true,
        }
    }

    /// What the button says, and which steps it takes.
    fn says(scene: &Scene) -> String {
        match next(scene) {
            Next::Do { label, order } => {
                let steps = [
                    (order.branch, 'b'),
                    (order.commit, 'c'),
                    (order.pull, 'l'),
                    (order.push, 'p'),
                    (order.pull_request, 'r'),
                ];
                let steps: String = steps.iter().filter(|(on, _)| *on).map(|(_, c)| *c).collect();
                format!("[{label}] {steps}")
            }
            Next::Overwrite => "[!]".into(),
            Next::Pull(number, word) => format!("({word} #{number})"),
            Next::Say(line) => line.to_owned(),
        }
    }

    #[test]
    fn with_files_ticked_it_commits_and_does_what_was_chosen_last() {
        let level = branch("fix/x", Some((0, 0)));
        let said = |after, pull, standing: &Standing| {
            says(&Scene { ticked: 3, files: 4, after, pull, ..scene(standing) })
        };
        assert_eq!(said(After::Push, Pull::Unknown, &level), "[Commit 3 and push] cp");
        assert_eq!(said(After::Nothing, Pull::Unknown, &level), "[Commit 3 files] c");
        let many =
            says(&Scene { ticked: 5000, files: 5000, after: After::Nothing, ..scene(&level) });
        assert_eq!(many, "[Commit 5,000 files] c");
        let all = "[Commit 3, push, pull request] cpr";
        assert_eq!(said(After::PullRequest, Pull::Possible, &level), all);
        // It has one already, or can have none.
        assert_eq!(said(After::PullRequest, Pull::Open(7), &level), "[Commit 3 and push] cp");
        assert_eq!(said(After::PullRequest, Pull::Never, &level), "[Commit 3 and push] cp");
        // On the branch everybody's work goes to it takes one of its own, whoever says which it is.
        let main = Standing { default: true, ..branch("main", Some((0, 2))) };
        let own = "[Commit 3 to a new branch] bcpr";
        assert_eq!(said(After::PullRequest, Pull::Unknown, &main), own);
        assert_eq!(said(After::PullRequest, Pull::Default, &level), own);
        assert_eq!(said(After::PullRequest, Pull::Never, &main), "[Commit 3 and sync] clp");
        assert_eq!(said(After::Push, Pull::Default, &main), "[Commit 3 and sync] clp");
        let new = branch("fix/x", None);
        assert_eq!(said(After::Push, Pull::Unknown, &new), "[Commit 3 and publish] cp");
        // The other side went on: a push alone would be refused.
        let behind = branch("main", Some((1, 2)));
        assert_eq!(said(After::Push, Pull::Unknown, &behind), "[Commit 3 and sync] clp");
        // Nowhere to go: no remote, one of several, no branch, one that was taken in there.
        let nowhere = Standing { target: None, upstream: None, ..branch("main", None) };
        assert_eq!(said(After::Push, Pull::Unknown, &nowhere), "[Commit 3 files] c");
        assert_eq!(said(After::PullRequest, Pull::Unknown, &nowhere), "[Commit 3 files] c");
        let gone = Standing { removed: true, ..branch("fix/x", None) };
        assert_eq!(said(After::Push, Pull::Unknown, &gone), "[Commit 3 files] c");
        let one = Scene { ticked: 1, after: After::Nothing, ..scene(&level) };
        assert_eq!(says(&one), "[Commit 1 file] c");
    }

    #[test]
    fn with_none_it_does_what_the_branch_needs() {
        let on = |name: &str, apart| says(&scene(&branch(name, apart)));
        assert_eq!(on("fix/x", Some((2, 0))), "[Push 2] p");
        assert_eq!(on("fix/x", Some((0, 2))), "[Pull 2] l");
        assert_eq!(on("fix/x", Some((1, 2))), "[Sync] lp");
        assert_eq!(on("fix/x", None), "[Publish branch] p");
        assert_eq!(on("fix/x", Some((0, 0))), "Everything is pushed");
        let replaced = Standing { replaced: true, ..branch("fix/x", Some((1, 1))) };
        assert_eq!(says(&scene(&replaced)), "[!]");
        let more = Scene { ticked: 1, files: 1, ..scene(&replaced) };
        assert_eq!(says(&more), "[Commit 1 file] c", "no merge of what was replaced");
        let level = branch("fix/x", Some((0, 0)));
        let with = |pull| says(&Scene { pull, ..scene(&level) });
        assert_eq!(with(Pull::Possible), "[Open pull request] r");
        assert_eq!(with(Pull::Open(214)), "(Open #214)");
        assert_eq!(with(Pull::Merged(214)), "(Merged #214)");
        assert_eq!(with(Pull::Never), "Everything is pushed");
        let unticked = Scene { files: 2, ..scene(&level) };
        assert_eq!(says(&unticked), "No file is ticked");
        let fresh = Standing { fresh: true, ..branch("fix/x", None) };
        assert_eq!(says(&scene(&fresh)), "Nothing on this branch yet");
        let alone = Standing { branch: Some("main".into()), ..Standing::default() };
        assert_eq!(says(&scene(&alone)), "Everything is committed");
        let nothing = Standing::default();
        assert_eq!(says(&Scene { begun: false, ..scene(&nothing) }), "Nothing to commit yet");
    }

    #[test]
    fn what_is_open_comes_first() {
        let level = branch("fix/x", Some((0, 0)));
        let merge = Scene { operation: Some(Kind::Merge), ..scene(&level) };
        assert_eq!(says(&merge), "[Commit merge and push] cp");
        assert_eq!(says(&Scene { conflicts: 1, ..merge }), "Resolve the conflicts first");
        let rebase = Scene { operation: Some(Kind::Rebase), ticked: 2, ..scene(&level) };
        assert_eq!(says(&rebase), "Finish the rebase first");
        let amend = Scene { amend: true, files: 2, ..scene(&level) };
        assert_eq!(says(&amend), "[Change last commit] c");
        assert_eq!(says(&Scene { ticked: 1, ..amend }), "[Add 1 file to last commit] c");
    }

    #[test]
    fn a_report_is_one_plain_line() {
        let to = |n: u32| Some((n, "main".to_owned()));
        let done = |report: Report| report.done().unwrap_or_default();
        let none = Report::default;
        assert_eq!(done(Report { pushed: to(2), ..none() }), "Pushed 2 commits to main");
        let both = Report { committed: Some(3), pushed: to(1), ..none() };
        assert_eq!(done(both), "Pushed 1 commit to main");
        let sync = Report { pulled: Some(2), pushed: to(1), ..none() };
        assert_eq!(done(sync), "Pulled 2, pushed 1 to main");
        assert_eq!(done(Report { committed: Some(1), ..none() }), "Committed 1 file");
        let new = Report { pushed: to(4), published: true, ..none() };
        assert_eq!(done(new), "Published main");
        assert_eq!(done(Report { pulled: Some(0), ..none() }), "Already up to date");
        let at =
            |at, why: &str| Some(Stopped { at, why: why.into(), ahead: false, conflicts: false });
        let half = Report { committed: Some(3), stopped: at(Stage::Push, "no way"), ..none() };
        assert_eq!(half.trouble().unwrap(), "Committed 3 files. Not pushed: no way");
        let first = Report { stopped: at(Stage::Commit, "no name"), ..none() };
        assert_eq!((first.done(), first.trouble().unwrap()), (None, "no name".into()));
        let kept = Report { committed: Some(3), index_moved: true, ..none() };
        assert_eq!(done(kept), "Committed 3 files. What is staged is not as it was");
        let hook = at(Stage::Commit, "no newline");
        let hook = Report { branch: Some("fix/x".into()), stopped: hook, ..none() };
        assert_eq!(hook.trouble().unwrap(), "fix/x is a new branch. no newline");
        let merge = at(Stage::Pull, "Both sides changed the same lines");
        let merge = Report { committed: Some(3), stopped: merge, ..none() };
        let line = "Committed 3 files. Both sides changed the same lines";
        assert_eq!(merge.trouble().unwrap(), line);
    }

    #[test]
    fn what_was_chosen_reads_back() {
        for after in [After::Nothing, After::Push, After::PullRequest] {
            assert_eq!(After::from_name(after.name()), Some(after));
        }
        assert_eq!(After::from_name("rebase"), None);
    }
}
