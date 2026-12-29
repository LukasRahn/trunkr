//! The repository's branches, local and remote, from one `for-each-ref`: the branch list of the Git
//! tab and of "New worktree". And what that list does with them: switch, make, delete.

use std::collections::HashSet;

use trunkr_core::git_names::validate_branch_name;
use trunkr_core::projects::free_folder;

use crate::remote::why;
use crate::run::{Call, Failed, HOOKS, LOCAL, SCAN, WRITE};
use crate::service::{Git, RepoAt, failure, not_run};
use crate::worktrees::{is_free, same_path};

/// How many fields [`ARGS`] asks for, each ended by a NUL.
const FIELDS: usize = 10;

/// A NUL behind the last field too: a worktree's path may hold a line break, and then only the
/// count of fields says where a record ends.
const ARGS: [&str; 5] = [
    "for-each-ref",
    "--format=%(refname)%00%(HEAD)%00%(objectname)%00%(symref)%00%(upstream)%00\
     %(upstream:remotename)%00%(push)%00%(push:remotename)%00%(worktreepath)%00\
     %(committerdate:unix)%00",
    "--sort=-committerdate",
    "refs/heads",
    "refs/remotes",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// The full ref (`refs/heads/x`, `refs/remotes/origin/x`): the one name no tag shares.
    pub full: String,
    /// `x`, without the remote.
    pub name: String,
    /// `None`: a local branch.
    pub remote: Option<String>,
    pub id: String,
    /// The full ref it follows.
    pub upstream: Option<String>,
    /// The remote of `upstream`; `None` too when that is a local branch.
    pub upstream_remote: Option<String>,
    /// The full ref a push writes, where git's configuration names exactly one.
    pub push: Option<String>,
    /// The remote a push goes to, where one is configured.
    pub push_remote: Option<String>,
    /// The folder it is checked out in.
    pub worktree: Option<String>,
    /// When its last commit was made, in unix seconds.
    pub when: i64,
}

/// What became of [`Git::name_branch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamedBranch {
    /// Its name now.
    Done(String),
    /// It is no longer the branch that was made, or it is known elsewhere under its name.
    Never,
    /// Something else is under way in the checkout, or git did not answer.
    Later,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Branches {
    /// The one with the newest commit first.
    pub all: Vec<Branch>,
    /// The full name of the one checked out in the folder asked about. `None`: a detached HEAD, or
    /// a branch without a commit yet.
    pub here: Option<String>,
    /// The full name of the branch new work starts from: where `origin/HEAD` points, else
    /// `origin/main`, `origin/master`, else `here`.
    pub default: Option<String>,
}

impl Git {
    /// Every branch of the repository `root` is a checkout of.
    pub fn branches(&self, root: &str) -> Result<Branches, String> {
        self.gate(root)?;
        let out = self.run(&Call::new(&ARGS, root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git for-each-ref failed"));
        }
        Ok(parse(&out.stdout))
    }

    /// Whether names that differ only in case are one branch in the repository `root`: git looked at
    /// the disk as it made it. Not known counts as no, as it does for git.
    pub fn folds_case(&self, root: &str) -> bool {
        let args = ["config", "--type=bool", "--get", "core.ignorecase"];
        self.gate(root).is_ok()
            && matches!(self.run(&Call::new(&args, root, &LOCAL)), Ok(out) if out.stdout.trim() == "true")
    }

    /// Switches the checkout to a branch. One of a remote gets a local one of its name, which
    /// follows it. git refuses when that would write over something that is not committed.
    ///
    /// The `--` at the end means refs only: without it a name that is also a file's would be that
    /// file, and `git checkout README.md` silently reverts it.
    pub fn switch(&self, at: &RepoAt, to: &Branch) -> Result<(), String> {
        let name = to.name.as_str();
        let track = ["checkout", "--track", "-b", name, &to.full, "--"];
        let args = if to.remote.is_some() { &track[..] } else { &["checkout", name, "--"] };
        self.check_out(at, args, name, Some(&to.full))
    }

    /// Makes the branch `name` at the commit checked out, and switches to it.
    pub fn new_branch(&self, at: &RepoAt, name: &str) -> Result<(), String> {
        self.check_out(at, &["checkout", "-b", name, "--"], name, None)
    }

    /// `to`: where that is another commit.
    fn check_out(
        &self,
        at: &RepoAt,
        args: &[&str],
        name: &str,
        to: Option<&str>,
    ) -> Result<(), String> {
        self.gate(&at.root)?;
        if let Some(invalid) = validate_branch_name(name) {
            return Err(invalid.into());
        }
        if let Some(to) = to {
            self.past_no_link(at, &[&format!("HEAD..{to}")])?;
        }
        let out = self.write(&Call::new(args, &at.root, &HOOKS)).map_err(not_run)?;
        if out.code != 0 {
            return Err(why(&out.stderr, "git checkout failed"));
        }
        Ok(())
    }

    /// Gives the branch `made` for the worktree at `path` the name `name`, or that one with a number
    /// where there is such a branch. Only while nobody else goes by the old name: it is checked out
    /// there still, follows nothing, no remote has it, and no merge or rebase is under way.
    pub fn name_branch(&self, path: &str, made: &str, name: &str) -> NamedBranch {
        if validate_branch_name(name).is_some() {
            return NamedBranch::Never;
        }
        let Ok(at) = self.repo_at(path) else { return NamedBranch::Later };
        if !same_path(&at.root, path) {
            return NamedBranch::Never;
        }
        // A rebase detaches HEAD, so this comes before the look at what is checked out.
        if self.operation(&at) != Ok(None) {
            return NamedBranch::Later;
        }
        let Ok(branches) = self.branches(&at.root) else { return NamedBranch::Later };
        let full = format!("refs/heads/{made}");
        let own = branches.all.iter().find(|b| b.full == full && b.upstream.is_none());
        let pushed = branches.all.iter().any(|b| b.remote.is_some() && b.name == made);
        if own.is_none() || pushed || branches.here.as_ref() != Some(&full) {
            return NamedBranch::Never;
        }
        match self.follows(&at.root, made) {
            Some(false) => {}
            Some(true) => return NamedBranch::Never,
            None => return NamedBranch::Later,
        }
        let name = free_folder(name, |name| !is_free(&branches, name));
        let args = ["branch", "-m", "--", made, &name];
        match self.write(&Call::new(&args, &at.root, &WRITE)) {
            Ok(out) if out.code == 0 => NamedBranch::Done(name),
            _ => NamedBranch::Later,
        }
    }

    /// Whether the settings name a branch of a remote for the local branch `name`: a repository that
    /// keeps track of its main branch alone (`clone --depth`) has no other sign of a push. `None`:
    /// git did not say.
    fn follows(&self, root: &str, name: &str) -> Option<bool> {
        let key = format!("branch.{name}.merge");
        let out = self.run(&Call::new(&["config", "--get", &key], root, &LOCAL)).ok()?;
        // 1: there is no such setting.
        matches!(out.code, 0 | 1).then_some(out.code == 0)
    }

    /// Deletes a local branch whose commits are all in another one.
    pub fn delete_branch(&self, at: &RepoAt, name: &str) -> Result<(), String> {
        self.gate(&at.root)?;
        let out = self.write(&Call::new(&["branch", "-d", "--", name], &at.root, &WRITE));
        let out = out.map_err(not_run)?;
        if out.stderr.contains("not fully merged") {
            return Err("Not merged. Delete it in a terminal".into());
        }
        if out.code != 0 {
            return Err(failure(&out.stderr, "git branch failed"));
        }
        Ok(())
    }

    /// Whether the commit checked out is on no branch and has no tag, so that switching away loses it
    /// from sight. Yes too when git cannot say, or not in time.
    pub fn is_adrift(&self, at: &RepoAt) -> Result<bool, String> {
        self.gate(&at.root)?;
        let args = ["rev-list", "-n1", "HEAD", "--not", "--branches", "--remotes", "--tags", "--"];
        match self.run(&Call::new(&args, &at.root, &SCAN)) {
            Ok(out) => Ok(out.code != 0 || !out.stdout.trim().is_empty()),
            Err(Failed::TimedOut) => Ok(true),
            Err(failed) => Err(not_run(failed)),
        }
    }
}

fn parse(stdout: &str) -> Branches {
    let fields: Vec<&str> = stdout.split('\0').collect();
    // An answer cut short ends in half a record, which is left out.
    let (records, _) = fields.as_chunks::<FIELDS>();
    let full = |record: &[&str; FIELDS]| record[0].trim_start_matches('\n').to_owned();

    // `refs/remotes/a/b/c` does not say where the remote's name ends, which may hold a `/` itself:
    // the remotes named elsewhere do.
    let mut remotes: HashSet<String> = HashSet::new();
    let mut default = None;
    for record in records {
        remotes.extend([record[5], record[7]].iter().filter_map(|name| given(name)));
        if let Some(remote) = remote_head(&full(record), record[3]) {
            remotes.insert(remote.to_owned());
            if remote == "origin" {
                default = given(record[3]);
            }
        }
    }

    let mut found = Branches::default();
    for record in records {
        let full = full(record);
        // No branch, but the name of the remote's default one.
        if remote_head(&full, record[3]).is_some() {
            continue;
        }
        let (name, remote) = if let Some(name) = full.strip_prefix("refs/heads/") {
            (name.to_owned(), None)
        } else {
            // A tracking ref outside any remote (`refs/remotes/trunk`) is nothing to fetch or push.
            let Some((remote, name)) = split_remote(&full, &remotes) else { continue };
            (name.to_owned(), Some(remote.to_owned()))
        };
        if record[1] == "*" {
            found.here = Some(full.clone());
        }
        found.all.push(Branch {
            full,
            name,
            remote,
            id: record[2].to_owned(),
            upstream: given(record[4]),
            upstream_remote: given(record[5]),
            push: given(record[6]),
            push_remote: given(record[7]),
            worktree: given(record[8]),
            when: record[9].parse().unwrap_or(0),
        });
    }
    let there = |full: &String| found.all.iter().any(|b| b.full == *full);
    let usual = ["refs/remotes/origin/main", "refs/remotes/origin/master"].map(String::from);
    found.default = default.into_iter().chain(usual).find(there).or_else(|| found.here.clone());
    found
}

/// A field that says something. `.` is this repository itself, as the remote of a branch that
/// follows a local one.
fn given(field: &str) -> Option<String> {
    (!field.is_empty() && field != ".").then(|| field.to_owned())
}

/// The remote of `refs/remotes/<remote>/HEAD`, which only points at another ref (`symref`): a branch
/// may be named `x/HEAD`.
fn remote_head<'a>(full: &'a str, symref: &str) -> Option<&'a str> {
    full.strip_prefix("refs/remotes/")?.strip_suffix("/HEAD").filter(|_| !symref.is_empty())
}

/// `refs/remotes/<remote>/<name>` in its two parts: at the longest of `remotes` that fits, else at
/// the first `/`.
fn split_remote<'a>(full: &'a str, remotes: &HashSet<String>) -> Option<(&'a str, &'a str)> {
    let rest = full.strip_prefix("refs/remotes/")?;
    let cuts = rest.match_indices('/').map(|(at, _)| at);
    let at = cuts.rev().find(|&at| remotes.contains(&rest[..at])).or_else(|| rest.find('/'))?;
    Some((&rest[..at], &rest[at + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One record as git prints it: ref, `*` where checked out, symref, upstream and its remote,
    /// push and its remote, worktree.
    fn record(at: [&str; 8]) -> String {
        let [full, head, symref, upstream, upstream_remote, push, push_remote, worktree] = at;
        [full, head, "1a2b", symref, upstream, upstream_remote, push, push_remote, worktree, "17"]
            .map(|field| format!("{field}\0"))
            .concat()
            + "\n"
    }

    const ORIGIN_X: &str = "refs/remotes/origin/feat/x";

    #[test]
    fn local_and_remote_branches_are_told_apart_and_carry_where_they_go() {
        let raw = [
            record(["refs/heads/feat/x", "*", "", ORIGIN_X, "origin", ORIGIN_X, "origin", "/r"]),
            record(["refs/heads/y", " ", "", "refs/heads/feat/x", ".", "", "", "/a\nb"]),
            record([
                "refs/remotes/origin/HEAD",
                " ",
                "refs/remotes/origin/dev",
                "",
                "",
                "",
                "",
                "",
            ]),
            record([ORIGIN_X, " ", "", "", "", "", "", ""]),
            record(["refs/remotes/origin/dev", " ", "", "", "", "", "", ""]),
            record(["refs/remotes/trunk", " ", "", "", "", "", "", ""]),
        ]
        .concat();
        let found = parse(&raw);
        let names: Vec<_> = found.all.iter().map(|b| (b.remote.as_deref(), &*b.name)).collect();
        let origin = Some("origin");
        assert_eq!(names, [(None, "feat/x"), (None, "y"), (origin, "feat/x"), (origin, "dev")]);
        assert_eq!(found.here.as_deref(), Some("refs/heads/feat/x"));
        assert_eq!(found.default.as_deref(), Some("refs/remotes/origin/dev"));
        let (x, y) = (&found.all[0], &found.all[1]);
        assert_eq!((x.upstream.as_deref(), x.upstream_remote.as_deref()), (Some(ORIGIN_X), origin));
        assert_eq!((x.push.as_deref(), x.push_remote.as_deref()), (Some(ORIGIN_X), origin));
        assert_eq!((&*x.id, x.when, x.worktree.as_deref()), ("1a2b", 17, Some("/r")));
        // It follows a local branch: no remote to fetch from. A path may hold a line break.
        assert_eq!((y.upstream.as_deref(), &y.upstream_remote), (Some("refs/heads/feat/x"), &None));
        assert_eq!((&y.push, y.worktree.as_deref()), (&None, Some("/a\nb")));
    }

    #[test]
    fn new_work_starts_from_origin_s_default_else_main_else_the_branch_here() {
        let here = record(["refs/heads/dev", "*", "", "", "", "", "", "/r"]);
        let plain = |full: &str| record([full, " ", "", "", "", "", "", ""]);
        let master = plain("refs/remotes/origin/master");
        let main = plain("refs/remotes/origin/main");
        // Left behind when the branch it names went.
        let stale =
            ["refs/remotes/origin/HEAD", " ", "refs/remotes/origin/old", "", "", "", "", ""];
        let default = |raw: &str| parse(raw).default;
        assert_eq!(default(&here).as_deref(), Some("refs/heads/dev"));
        let raw = [here.clone(), master.clone()].concat();
        assert_eq!(default(&raw).as_deref(), Some("refs/remotes/origin/master"));
        let raw = [record(stale), here.clone(), master, main].concat();
        assert_eq!(default(&raw).as_deref(), Some("refs/remotes/origin/main"));
        let detached = parse(&here.replace('*', " "));
        assert_eq!((detached.here, detached.default), (None, None));
        assert_eq!(parse(""), Branches::default());
        assert_eq!(parse(&here[..here.len() - 8]), Branches::default(), "half a record");
    }

    #[test]
    fn a_remote_whose_name_holds_a_slash_is_found_by_what_names_it() {
        let raw = [
            record([
                "refs/remotes/me/fork/HEAD",
                " ",
                "refs/remotes/me/fork/main",
                "",
                "",
                "",
                "",
                "",
            ]),
            record(["refs/remotes/me/fork/main", " ", "", "", "", "", "", ""]),
            record(["refs/remotes/you/fix/a", " ", "", "", "", "", "", ""]),
            // A branch of that name, which says nothing about its remote.
            record(["refs/remotes/you/fix/HEAD", " ", "", "", "", "", "", ""]),
        ]
        .concat();
        let found = parse(&raw).all;
        let names: Vec<_> = found.iter().map(|b| (b.remote.as_deref(), &*b.name)).collect();
        let you = Some("you");
        assert_eq!(names, [(Some("me/fork"), "main"), (you, "fix/a"), (you, "fix/HEAD")]);
    }
}
