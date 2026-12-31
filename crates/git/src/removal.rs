//! What goes with a worktree's folder: looked up before the question whether to remove it, and once
//! more before the removal.
//!
//! git itself refuses only for what its status shows. It deletes an ignored file (a `.env`) without a
//! word, and so it does with a file it was told to take for unchanged and with the commits of a
//! detached HEAD that no branch has.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::run::{Call, SCAN, Watch, one_line};
use crate::service::{Disk, Git, RepoAt, failure, not_run};
use crate::trust::UNTRUSTED_ACTION_MESSAGE;
use crate::worktrees::plan_removal;

/// Folders a build or a package manager makes again: never named as lost.
pub(crate) const MADE_AGAIN: [&str; 12] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    ".gradle",
    ".cache",
    "coverage",
];

/// How many ignored files are looked at, and for how long.
const MAX_FILES: usize = 200;
const MAX_TIME: Duration = Duration::from_secs(3);

/// Up to this size a file is compared with the main checkout's.
const MAX_COMPARED: u64 = 1024 * 1024;

/// The mode git keeps a submodule under.
const SUBMODULE: &str = "160000";

/// What a removal takes along.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemovalCheck {
    /// Changed, staged, new and conflicted files, as paths in the worktree.
    pub changed: Vec<String>,
    /// Commits of a detached HEAD that are on no branch, tag or remote.
    pub loose_commits: usize,
    /// Ignored files without the same one in the main checkout.
    pub ignored: Vec<String>,
    /// There were too many files to look at each.
    pub unknown: bool,
    /// Repositories inside it. They have a config of their own, so nobody looked into them.
    pub submodules: bool,
    /// The branch, and whether it is merged and so goes too. `None`: a detached HEAD.
    pub branch: Option<(String, bool)>,
    /// git removes it with `--force` only, though nothing may be lost: it knows of submodules.
    pub force: bool,
    /// The folder is gone already, and only git still lists it.
    pub gone: bool,
}

/// One kind of thing that would be lost, for the question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    /// `3 changed files`
    pub what: String,
    /// Which ones, where they have names.
    pub names: Vec<String>,
}

impl RemovalCheck {
    /// What would be lost, one entry for each kind. Empty: nothing.
    pub fn lost(&self) -> Vec<Lost> {
        let count = |n: usize, one: &str, more: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {more}"),
        };
        let files = |kind: &str, names: &[String]| Lost {
            what: count(names.len(), &format!("{kind} file"), &format!("{kind} files")),
            names: names.iter().map(|name| one_line(name)).collect(),
        };
        let line = |what: String| Lost { what, names: Vec::new() };
        let commits = count(self.loose_commits, "commit on no branch", "commits on no branch");
        [
            (!self.changed.is_empty()).then(|| files("changed", &self.changed)),
            (!self.ignored.is_empty()).then(|| files("ignored", &self.ignored)),
            (self.loose_commits > 0).then(|| line(commits)),
            self.submodules.then(|| line("Submodules, which were not checked".into())),
            self.unknown.then(|| line("Could not check every file".into())),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether the question that showed `shown` no longer says what goes.
    pub fn says_more_than(&self, shown: &RemovalCheck) -> bool {
        let new = |now: &[String], then: &[String]| now.iter().any(|name| !then.contains(name));
        new(&self.changed, &shown.changed)
            || new(&self.ignored, &shown.ignored)
            || self.loose_commits > shown.loose_commits
            || (self.unknown && !shown.unknown)
            || (self.submodules && !shown.submodules)
            || self.branch != shown.branch
    }
}

impl Git {
    /// What is lost when the worktree `path` of `root`'s repository goes. `Err` too where it cannot go:
    /// the main one, one git no longer lists.
    pub fn removal_check(&self, root: &str, path: &str) -> Result<RemovalCheck, String> {
        self.gate(root)?;
        let mut rows = self.list_worktrees(root, &[])?;
        self.know_merged(&mut rows, path);
        let path = plan_removal(&rows, path, false)?.path;
        let row = rows.iter().find(|row| row.entry.path == path).ok_or(UNTRUSTED_ACTION_MESSAGE)?;
        let branch = row.entry.branch.clone().map(|name| (name, row.merged));
        let mut check = RemovalCheck { branch, gone: row.gone, ..RemovalCheck::default() };
        if row.gone {
            return Ok(check);
        }
        if !self.adopt_linked(root, &path) {
            return Err(UNTRUSTED_ACTION_MESSAGE.into());
        }
        let at = self.repo_at(&path).map_err(|_| "git could not look into this worktree")?;
        let changes = self.changes(&at, &Watch::default())?;
        check.changed = changes.entries.into_iter().map(|entry| entry.path).collect();
        if check.branch.is_none() {
            check.loose_commits = self.loose_commits(&path)?;
        }

        let mut look = Look::new(Path::new(&path), Path::new(&rows[0].entry.path));
        self.look_at_index(&at, &mut look, &mut check)?;
        let modules = format!("{}/modules", at.git_dir.display());
        check.submodules |= self.is_there(&modules, None).unwrap_or(true);
        check.force |= check.submodules;
        for name in self.ignored(&path, &mut look)? {
            match at.disk {
                Disk::Here => look.at(&name),
                Disk::Server(_) => look.by_name(&name),
            }
        }
        check.ignored = look.found;
        check.unknown = look.unknown;
        Ok(check)
    }

    fn loose_commits(&self, path: &str) -> Result<usize, String> {
        let args = ["rev-list", "--count", "HEAD", "--not", "--branches", "--tags", "--remotes"];
        let out = self.run(&Call::new(&args, path, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git rev-list failed"));
        }
        out.stdout.trim().parse().map_err(|_| "git rev-list failed".to_owned())
    }

    /// What only the index knows: the submodules, and the files git was told to take for unchanged,
    /// whose changes no status shows. On a server any of these counts as lost: whether it is there,
    /// and as git has it, only a look at that disk would say.
    fn look_at_index(
        &self,
        at: &RepoAt,
        look: &mut Look,
        check: &mut RemovalCheck,
    ) -> Result<(), String> {
        let (path, here) = (at.root.as_str(), at.disk == Disk::Here);
        let out = self.run(&Call::new(&["ls-files", "--stage", "-v", "-z"], path, &SCAN));
        let out = out.map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git ls-files failed"));
        }
        look.unknown |= out.cut;
        let mut hidden = Vec::new();
        for record in out.stdout.split_terminator('\0') {
            let Some((facts, name)) = record.split_once('\t') else { continue };
            let mut facts = facts.split(' ');
            let (Some(tag), Some(mode), Some(id)) = (facts.next(), facts.next(), facts.next())
            else {
                continue;
            };
            if mode == SUBMODULE {
                check.force = true;
                let own = Path::new(path).join(name).join(".git");
                check.submodules |= !here || fs::symlink_metadata(own).is_ok();
            } else if tag == "S" || tag.starts_with(|c: char| c.is_ascii_lowercase()) {
                // In a sparse checkout nearly every file is one of these, and not there.
                if !here {
                    look.unknown = true;
                    break;
                }
                if look.is_late() {
                    break;
                }
                let there = fs::symlink_metadata(Path::new(path).join(name));
                if there.is_ok_and(|file| file.is_file()) && !name.contains('\n') {
                    hidden.push((name, id));
                }
            }
        }
        if hidden.is_empty() {
            return Ok(());
        }
        let names: String = hidden.iter().map(|(name, _)| format!("{name}\n")).collect();
        let args = ["hash-object", "--stdin-paths"];
        let call = Call { stdin: Some(names.as_bytes()), ..Call::new(&args, path, &SCAN) };
        let now = self.run(&call).map_err(not_run)?.stdout;
        let ids: Vec<&str> = now.lines().collect();
        let differs = |at: usize, id: &str| ids.get(at).is_none_or(|now| *now != id);
        for (at, (name, id)) in hidden.into_iter().enumerate() {
            if differs(at, id) {
                check.changed.push(name.to_owned());
            }
        }
        Ok(())
    }

    /// The files git ignores there; a folder of nothing else is one entry, which ends in `/`.
    fn ignored(&self, path: &str, look: &mut Look) -> Result<Vec<String>, String> {
        let args = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];
        let out = self.run(&Call::new(&args, path, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git ls-files failed"));
        }
        look.unknown |= out.cut;
        Ok(out.stdout.split_terminator('\0').map(str::to_owned).collect())
    }
}

/// The walk over ignored files: what of them is only in this worktree. It follows no link.
struct Look<'a> {
    worktree: &'a Path,
    main: &'a Path,
    until: Instant,
    left: usize,
    found: Vec<String>,
    unknown: bool,
}

impl<'a> Look<'a> {
    fn new(worktree: &'a Path, main: &'a Path) -> Look<'a> {
        let until = Instant::now() + MAX_TIME;
        Look { worktree, main, until, left: MAX_FILES, found: Vec::new(), unknown: false }
    }

    fn is_late(&mut self) -> bool {
        self.unknown |= Instant::now() >= self.until;
        self.unknown
    }

    /// [`Self::at`] by the name alone, a folder as one entry: for a server, whose files are not looked
    /// at and not compared.
    fn by_name(&mut self, name: &str) {
        let name = name.trim_end_matches('/');
        if self.left == 0 {
            self.unknown = true;
        } else if !name.split('/').any(|part| MADE_AGAIN.contains(&part)) {
            self.left -= 1;
            self.found.push(name.to_owned());
        }
    }

    /// `name` is a path in the worktree with `/`; a folder's may end in one.
    fn at(&mut self, name: &str) {
        let name = name.trim_end_matches('/');
        let (folders, last) = name.rsplit_once('/').unwrap_or(("", name));
        if folders.split('/').any(|folder| MADE_AGAIN.contains(&folder)) || self.is_late() {
            return;
        }
        let path = self.worktree.join(name);
        let file = match fs::symlink_metadata(&path) {
            Ok(file) => file,
            // Gone meanwhile; a name that is no text reaches the app as another one.
            Err(e) if e.kind() == io::ErrorKind::NotFound && !name.contains('\u{fffd}') => return,
            Err(_) => {
                self.unknown = true;
                return;
            }
        };
        if file.is_dir() {
            if MADE_AGAIN.contains(&last) {
                return;
            }
            let Ok(entries) = fs::read_dir(&path) else {
                self.unknown = true;
                return;
            };
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        self.at(&format!("{name}/{}", entry.file_name().to_string_lossy()))
                    }
                    Err(_) => self.unknown = true,
                }
                if self.unknown {
                    return;
                }
            }
        } else if file.is_file() && file.len() > 0 {
            if self.left == 0 {
                self.unknown = true;
                return;
            }
            self.left -= 1;
            if !same_file(&path, &self.main.join(name), file.len()) {
                self.found.push(name.to_owned());
            }
        }
    }
}

/// Whether `other` is a file that holds the same as `path`, which is `len` long.
fn same_file(path: &Path, other: &Path, len: u64) -> bool {
    let like = fs::symlink_metadata(other).is_ok_and(|o| o.is_file() && o.len() == len);
    let read = |path: &Path| fs::read(path).ok();
    like && len <= MAX_COMPARED && read(path).is_some_and(|text| read(other) == Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn the_question_names_each_kind_that_is_lost() {
        assert_eq!(RemovalCheck::default().lost(), []);
        let check = RemovalCheck {
            changed: names(&["src/a.rs", "b.rs", "c.rs"]),
            ignored: names(&[".env.local"]),
            loose_commits: 2,
            unknown: true,
            submodules: true,
            ..RemovalCheck::default()
        };
        let lost = check.lost();
        let what: Vec<&str> = lost.iter().map(|lost| lost.what.as_str()).collect();
        let want = [
            "3 changed files",
            "1 ignored file",
            "2 commits on no branch",
            "Submodules, which were not checked",
            "Could not check every file",
        ];
        assert_eq!(what, want);
        assert_eq!(lost[0].names, check.changed);
        assert_eq!(lost[1].names, [".env.local"]);
        assert!(lost[2].names.is_empty());
    }

    #[test]
    fn only_what_the_question_did_not_say_asks_again() {
        let shown = RemovalCheck {
            changed: names(&["a.rs", "b.rs"]),
            branch: Some(("fix".into(), false)),
            ..RemovalCheck::default()
        };
        let less = RemovalCheck { changed: names(&["b.rs"]), ..shown.clone() };
        assert!(!shown.says_more_than(&shown) && !less.says_more_than(&shown));
        for more in [
            RemovalCheck { changed: names(&["b.rs", "new.rs"]), ..shown.clone() },
            RemovalCheck { ignored: names(&[".env"]), ..shown.clone() },
            RemovalCheck { loose_commits: 1, ..shown.clone() },
            RemovalCheck { unknown: true, ..shown.clone() },
            // It said that the branch stays.
            RemovalCheck { branch: Some(("fix".into(), true)), ..shown.clone() },
        ] {
            assert!(more.says_more_than(&shown), "{more:?}");
        }
    }

    #[test]
    fn a_long_look_ends_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let (worktree, main) = (tmp.path().join("wt"), tmp.path().join("main"));
        for folder in [&worktree.join("logs"), &worktree.join("web/node_modules/x"), &main] {
            fs::create_dir_all(folder).unwrap();
        }
        for n in 0..=MAX_FILES {
            fs::write(worktree.join(format!("logs/{n}.log")), "x").unwrap();
        }
        fs::write(worktree.join("web/node_modules/x/index.js"), "x").unwrap();
        let mut look = Look::new(&worktree, &main);
        look.at("web/node_modules/");
        look.at("web/node_modules/x/index.js");
        assert!(look.found.is_empty() && !look.unknown);
        look.at("logs/");
        assert!(look.found.len() == MAX_FILES && look.unknown);
        let mut late = Look { until: Instant::now(), ..Look::new(&worktree, &main) };
        late.at("logs/");
        assert!(late.found.is_empty() && late.unknown);
    }
}
