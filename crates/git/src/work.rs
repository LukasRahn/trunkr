//! Where the work in a checkout stands, for its row in the list: what is not committed, how far its
//! branch is from the one it follows, and where a pull request of it would be. Meant to be asked of
//! every checkout now and then, so each answer takes as few calls as there can be.

use crate::changes::Changes;
use crate::github::{Spot, addresses, spot};
use crate::remote::{Apart, DEFAULTS, FORMAT, Own, own, own_name};
use crate::run::{Call, LOCAL, SCAN, Watch};
use crate::service::{Git, RepoAt, failure, not_run};

/// What is not committed in a checkout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uncommitted {
    pub files: usize,
    pub conflicts: usize,
    /// The lines, as far as they can be counted: none of a binary file, nor of very many files.
    pub added: u32,
    pub deleted: u32,
}

/// Where the branch of a checkout stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stands {
    pub branch: String,
    /// From the branch it follows, as the last fetch or push left it.
    pub apart: Apart,
    /// Where its pull request would be. `None`: it was never published, it is the branch everybody's
    /// work goes to, or its remote is no address a pull request could be at.
    pub spot: Option<Spot>,
}

impl Stands {
    /// Whether the branch is at another commit at its remote `now`, or there for the first time.
    pub fn is_elsewhere(&self, now: &Stands) -> bool {
        let there = |stands: &Stands| Some(stands.spot.as_ref()?.at_remote()?.to_owned());
        now.spot.is_some() && there(self) != there(now)
    }
}

/// How many branches are asked about in one go: more would not fit a command line.
const MOST: usize = 100;

/// `git for-each-ref`: a ref as [`own`] reads it, then its commit and what it points at.
const MORE: &str = "%(objectname)%00%(symref)%00";

impl Git {
    /// What is not committed in the checkout `at`. One call where nothing is.
    pub fn uncommitted(&self, at: &RepoAt, watch: &Watch) -> Result<Uncommitted, String> {
        let changes = self.changes(at, watch)?;
        if changes.entries.is_empty() {
            return Ok(Uncommitted::default());
        }
        let (added, deleted) = self.lines(at, &changes, watch)?;
        let conflicts = changes.entries.iter().filter(|e| e.conflict.is_some()).count();
        Ok(Uncommitted { files: changes.entries.len(), conflicts, added, deleted })
    }

    fn lines(&self, at: &RepoAt, all: &Changes, watch: &Watch) -> Result<(u32, u32), String> {
        let counts = self.counts(at, all, watch)?;
        let lines = counts.staged.values().chain(counts.unstaged.values()).flatten();
        Ok(lines.fold((0, 0), |(added, deleted), (a, d)| {
            (u32::saturating_add(added, *a), u32::saturating_add(deleted, *d))
        }))
    }

    /// Where the branches of `root`'s worktrees stand, each with the commit it is at, in two calls
    /// for all of them. Nothing goes over the network.
    pub fn branches_stand(
        &self,
        root: &str,
        branches: &[(String, String)],
    ) -> Result<Vec<Stands>, String> {
        self.gate(root)?;
        let branches = &branches[..branches.len().min(MOST)];
        if branches.is_empty() {
            return Ok(Vec::new());
        }
        let out = self.run(&Call::new(&["remote", "-v"], root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git remote failed"));
        }
        let remotes = addresses(&out.stdout);
        let names: Vec<String> = remotes.iter().map(|it| it.remote.clone()).collect();
        let mut refs: Vec<String> =
            branches.iter().map(|(name, _)| format!("refs/heads/{name}")).collect();
        for remote in &names {
            refs.push(format!("refs/remotes/{remote}/HEAD"));
            refs.extend(branches.iter().map(|(name, _)| format!("refs/remotes/{remote}/{name}")));
        }
        let format = format!("{FORMAT}{MORE}");
        let mut args = vec!["for-each-ref", &format];
        args.extend(refs.iter().map(String::as_str));
        let out = self.run(&Call::new(&args, root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git for-each-ref failed"));
        }
        let listed = Listed::of(&out.stdout);
        let stands = branches.iter().filter_map(|(name, tip)| {
            let own = listed.own(&format!("refs/heads/{name}"))?;
            let apart = own.upstream.as_ref().and_then(|it| it.apart).unwrap_or_default();
            let spot = listed.target(name, &own, &names).and_then(|(remote, there)| {
                let tips = [Some(tip.as_str()), there].into_iter().flatten().map(str::to_owned);
                spot(&remotes, &remote, name, tips.collect())
            });
            Some(Stands { branch: name.clone(), apart, spot })
        });
        Ok(stands.collect())
    }
}

/// The records of a listing: what [`own`] reads, a commit, what the ref points at.
struct Listed<'a>(Vec<(&'a str, &'a str, &'a str)>);

impl<'a> Listed<'a> {
    fn of(stdout: &'a str) -> Listed<'a> {
        // git ends each record with a line break behind the last field.
        let records = stdout.split_inclusive("\0\n").filter_map(|record| {
            let record = record.strip_suffix("\0\n")?;
            let (rest, symref) = record.rsplit_once('\0')?;
            let (own, id) = rest.rsplit_once('\0')?;
            Some((own, id, symref))
        });
        Listed(records.collect())
    }

    fn find(&self, full: &str) -> Option<&(&'a str, &'a str, &'a str)> {
        self.0.iter().find(|(own, ..)| own.split('\0').next() == Some(full))
    }

    fn own(&self, full: &str) -> Option<Own> {
        own(&format!("{}\0", self.find(full)?.0), full)
    }

    /// The remote the branch `name` is published at, or was until it was taken in there and deleted,
    /// and the commit it is at there.
    fn target(
        &self,
        name: &str,
        own: &Own,
        remotes: &[String],
    ) -> Option<(String, Option<&'a str>)> {
        let named = own.push.clone().filter(|to| to.name == name);
        let to = named.or_else(|| own_name(name, own, remotes))?;
        let remote = to.remote?;
        let default = self.find(&format!("refs/remotes/{remote}/HEAD"));
        let is_default = match default.map(|(_, _, symref)| *symref).filter(|to| !to.is_empty()) {
            Some(default) => default == to.full,
            None => DEFAULTS.contains(&name),
        };
        let there = self.find(&to.full).map(|(_, id, _)| *id);
        let was = || own.upstream.as_ref().is_some_and(|it| it.full == to.full);
        (!is_default && (there.is_some() || was())).then_some((remote, there))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record as git prints it: the ref, what it follows with its remote and how far that is, where
    /// a push goes likewise, its commit and what it points at.
    fn record(fields: [&str; 9]) -> String {
        fields.map(|field| format!("{field}\0")).concat() + "\n"
    }

    #[test]
    fn a_branch_has_a_pull_request_only_where_it_was_published() {
        let x = "refs/remotes/origin/feat/x";
        let gone = "refs/remotes/origin/gone";
        let raw = [
            record(["refs/heads/feat/x", x, "origin", "ahead 2", x, "origin", "ahead 2", "1a", ""]),
            record(["refs/heads/feat/x/y", "", "", "", "", "", "", "9f", ""]),
            record(["refs/heads/new", "", "", "", "", "", "", "2b", ""]),
            record(["refs/heads/bare", "", "", "", "", "", "", "3c", ""]),
            record(["refs/heads/gone", gone, "origin", "gone", gone, "origin", "gone", "4d", ""]),
            record(["refs/heads/dev", "", "", "", "", "", "", "5e", ""]),
            record([
                "refs/remotes/origin/HEAD",
                "",
                "",
                "",
                "",
                "",
                "",
                "5e",
                "refs/remotes/origin/dev",
            ]),
            record(["refs/remotes/origin/dev", "", "", "", "", "", "", "5e", ""]),
            record(["refs/remotes/origin/bare", "", "", "", "", "", "", "33", ""]),
            record([x, "", "", "", "", "", "", "1b", ""]),
        ]
        .concat();
        let listed = Listed::of(&raw);
        let remotes = ["origin".to_owned()];
        let target = |name: &str| {
            let own = listed.own(&format!("refs/heads/{name}")).unwrap();
            listed.target(name, &own, &remotes)
        };
        let origin = || "origin".to_owned();
        assert_eq!(target("feat/x"), Some((origin(), Some("1b"))));
        assert_eq!(
            listed.own("refs/heads/feat/x").unwrap().upstream.unwrap().apart.unwrap().ahead,
            2
        );
        assert_eq!(target("new"), None, "never published");
        assert_eq!(
            target("bare"),
            Some((origin(), Some("33"))),
            "published, but it follows nothing"
        );
        assert_eq!(target("gone"), Some((origin(), None)), "deleted there: it may be merged");
        assert_eq!(target("dev"), None, "the branch everybody's work goes to");
    }
}
