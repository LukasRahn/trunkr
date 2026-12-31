//! Which of a repository's checkouts change the same lines, before anybody merges them: what each has of
//! its own, committed or not, is compared with the others'.
//!
//! Two of them clash where git could not merge one after the other. git itself says so of commits alone
//! (`merge-tree`), and most of the work of an agent is not committed yet. So this goes by the lines, as
//! git's own merge does: both sides are held against the commit they have in common, and two changes
//! that touch each other there are a clash. That writes nothing, not even an object, and any git can do
//! it. Files a program writes (a lock file, what a build makes) are left out: nobody resolves those by
//! hand.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use crate::diff::DIFF_ARGS;
use crate::follow::Trunk;
use crate::removal::MADE_AGAIN;
use crate::run::{Call, LOCAL, SCAN, Watch};
use crate::service::{Git, failure, lock, not_run};
use crate::worktrees::same_path;

/// How many files two of them are compared in, how many diffs one look takes for that, and how many
/// lines of a change are kept to be shown.
const COMPARED: usize = 100;
const DIFFS: usize = 600;
const SHOWN: usize = 60;
/// Up to this size a file without lines is compared with the other's.
const MAX_WHOLE: u64 = 4 * 1024 * 1024;

/// Files a program keeps.
const KEPT: [&str; 18] = [
    "cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "deno.lock",
    "composer.lock",
    "gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "pdm.lock",
    "pipfile.lock",
    "go.sum",
    "flake.lock",
    "packages.lock.json",
    "podfile.lock",
];
const KEPT_ENDS: [&str; 10] = [
    ".min.js",
    ".min.css",
    ".js.map",
    ".css.map",
    ".snap",
    ".pb.go",
    ".g.dart",
    ".designer.cs",
    ".generated.ts",
    ".generated.cs",
];

/// Whether a program writes the file, not a person.
fn is_made(path: &str) -> bool {
    let path = path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    KEPT.contains(&name)
        || KEPT_ENDS.iter().any(|end| name.ends_with(end))
        || path.split('/').any(|part| part == "generated" || MADE_AGAIN.contains(&part))
}

/// One change of a file, held against the commit both sides have in common.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The line it begins at there, from 0, and how many go.
    at: u32,
    goes: u32,
    /// The first line of it in the file as it is now, from 1, and how many it has there.
    pub line: u32,
    pub lines: u32,
    /// What goes and what comes, the first lines of each.
    pub old: Vec<String>,
    pub new: Vec<String>,
}

impl Change {
    /// git's own rule: with no line between them they are one place.
    fn meets(&self, other: &Change) -> bool {
        self.at + self.goes >= other.at && other.at + other.goes >= self.at
    }

    /// `line 12`, `lines 12 to 14`
    pub fn says(&self) -> String {
        match self.lines {
            0 | 1 => format!("line {}", self.line.max(1)),
            n => format!("lines {} to {}", self.line, self.line + n - 1),
        }
    }
}

/// A file two checkouts change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Met {
    pub path: String,
    /// The changes of both that touch each other. Empty: the file has no lines, or one of them has it
    /// new or deleted.
    pub places: Vec<(Change, Change)>,
}

/// Two checkouts that cannot both be merged as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    /// Their folders, as they were asked about.
    pub sides: (String, String),
    pub files: Vec<Met>,
}

/// What a checkout has that the branch everybody's work goes to has not.
struct Own<'a> {
    folder: &'a str,
    head: String,
    /// The commit its `files` are held against.
    from: String,
    files: BTreeSet<String>,
    /// Those of them git does not know yet.
    new: BTreeSet<String>,
}

/// The changes of a file in a checkout since a commit, by all three; `None`: it has no lines. Most are
/// asked for once for each of the others.
type Diffs = HashMap<(String, String, String), Option<Vec<Change>>>;

/// The changes in the diff of `path`. `None`: it has no lines to compare.
fn changes_of(diff: &str) -> Option<Vec<Change>> {
    let mut changes: Vec<Change> = Vec::new();
    for line in diff.split_inclusive('\n') {
        let text = line.trim_end_matches(['\n', '\r']);
        if let Some(rest) = text.strip_prefix("@@ -") {
            let (old, rest) = rest.split_once(" +")?;
            let (new, _) = rest.split_once(" @@")?;
            let ((from, goes), (line, lines)) = (range(old)?, range(new)?);
            // A change that only adds is behind the line it names.
            let at = if goes == 0 { from } else { from - 1 };
            changes.push(Change { at, goes, line, lines, ..Change::default() });
        } else if let Some(change) = changes.last_mut() {
            let (list, text) = match text.split_at_checked(1) {
                Some(("-", text)) => (&mut change.old, text),
                Some(("+", text)) => (&mut change.new, text),
                _ => continue,
            };
            if list.len() < SHOWN {
                list.push(text.to_owned());
            }
        }
    }
    (!changes.is_empty()).then_some(changes)
}

/// `12,3`, or `12` for one line.
fn range(text: &str) -> Option<(u32, u32)> {
    let (from, many) = text.split_once(',').unwrap_or((text, "1"));
    Some((from.parse().ok()?, many.parse().ok()?))
}

/// The changes of both sides that touch each other, but for those that are the same.
fn meeting(a: &[Change], b: &[Change]) -> Vec<(Change, Change)> {
    let mut places = Vec::new();
    for one in a {
        for other in b.iter().filter(|other| one.meets(other)) {
            let same = (one.at, one.goes, one.lines) == (other.at, other.goes, other.lines)
                && one.new == other.new;
            if !same {
                places.push((one.clone(), other.clone()));
            }
        }
    }
    places
}

impl Git {
    /// Which of the checkouts in `folders`, all of `root`'s repository, clash. Only what is not in
    /// `trunk` counts, and none whose work is all taken in.
    pub fn clashes(
        &self,
        root: &str,
        trunk: &Trunk,
        folders: &[String],
        watch: &Watch,
    ) -> Result<Vec<Clash>, String> {
        self.gate(root)?;
        let mut all: Vec<Own> = Vec::new();
        for folder in folders {
            if watch.cancelled() {
                return Ok(Vec::new());
            }
            // One that cannot be looked at is no reason to leave out the others.
            let own = self.own_of(root, trunk, folder);
            all.extend(own.ok().filter(|own| !own.files.is_empty()));
        }
        let (mut found, mut diffs) = (Vec::new(), Diffs::new());
        for (n, a) in all.iter().enumerate() {
            for b in &all[n + 1..] {
                if a.files.is_disjoint(&b.files) || watch.cancelled() {
                    continue;
                }
                let files = self.compare(a, b, &mut diffs)?;
                if !files.is_empty() {
                    let sides = (a.folder.to_owned(), b.folder.to_owned());
                    found.push(Clash { sides, files });
                }
            }
        }
        Ok(found)
    }

    fn own_of<'a>(&self, root: &str, trunk: &Trunk, folder: &'a str) -> Result<Own<'a>, String> {
        if !same_path(root, folder) && !self.adopt_linked(root, folder) {
            return Err("git could not look into this worktree".into());
        }
        let run = |args: &[&str], opts| {
            let out = self.run(&Call::new(args, folder, opts)).map_err(not_run)?;
            match out.code {
                0 => Ok(out.stdout),
                _ => Err(failure(&out.stderr, "git could not compare this worktree")),
            }
        };
        let head = run(&["rev-parse", "HEAD"], &LOCAL)?.trim().to_owned();
        let from = run(&["merge-base", "HEAD", &trunk.tip], &SCAN)?.trim().to_owned();
        // Squashed on its way in, its commits still read as its own.
        let taken = from != head
            && (lock(&self.taken).at_github.contains(&head)
                || self.is_in(folder, &trunk.tip, &head));
        if taken {
            return Ok(Own { folder, head, from, files: BTreeSet::new(), new: BTreeSet::new() });
        }
        let args = [&DIFF_ARGS[..], &["--name-only", "--no-renames", "-z", &from, "--"]].concat();
        let changed = run(&args, &SCAN)?;
        let new = run(&["ls-files", "--others", "--exclude-standard", "-z"], &SCAN)?;
        let paths = |listed: &str| -> BTreeSet<String> {
            let paths = listed.split_terminator('\0');
            let paths = paths.filter(|path| !path.ends_with('/') && !is_made(path));
            paths.map(str::to_owned).collect()
        };
        let new = paths(&new);
        let files = paths(&changed).into_iter().chain(new.iter().cloned()).collect();
        Ok(Own { folder, head, from, files, new })
    }

    /// Which files of `own` are others than in the commit `base`.
    fn since(&self, own: &Own, base: &str) -> Result<BTreeSet<String>, String> {
        if own.from == base {
            return Ok(own.files.clone());
        }
        let args = ["--name-only", "--no-renames", "-z", base, "--"];
        let args = [&DIFF_ARGS[..], &args].concat();
        let out = self.run(&Call::new(&args, own.folder, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git diff failed"));
        }
        let changed = out.stdout.split_terminator('\0').filter(|path| own.files.contains(*path));
        Ok(changed.map(str::to_owned).chain(own.new.iter().cloned()).collect())
    }

    fn compare(&self, a: &Own, b: &Own, diffs: &mut Diffs) -> Result<Vec<Met>, String> {
        let base = self.run(&Call::new(&["merge-base", &a.head, &b.head], a.folder, &SCAN));
        let base = base.map_err(not_run)?.stdout.trim().to_owned();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        // Where one goes on from the other's commits, those are no change of its own.
        let (of_a, of_b) = (self.since(a, &base)?, self.since(b, &base)?);
        let mut met = Vec::new();
        for path in of_a.intersection(&of_b).take(COMPARED) {
            if diffs.len() >= DIFFS {
                break;
            }
            // Text that looks like a diff of its own is no trouble: each file has a call.
            let mut of = |side: &Own| {
                let key = (side.folder.to_owned(), base.clone(), path.clone());
                if let Some(known) = diffs.get(&key) {
                    return Ok(known.clone());
                }
                let own = ["--unified=0", "--no-renames", &base, "--", path];
                let args = [&["--literal-pathspecs"], &DIFF_ARGS[..], &own].concat();
                let out = self.run(&Call::new(&args, side.folder, &SCAN)).map_err(not_run)?;
                if out.code != 0 {
                    return Err(failure(&out.stderr, "git diff failed"));
                }
                Ok(diffs.entry(key).or_insert_with(|| changes_of(&out.stdout)).clone())
            };
            let places = match (of(a)?, of(b)?) {
                (Some(a), Some(b)) => match meeting(&a, &b) {
                    places if places.is_empty() => continue,
                    places => places,
                },
                // Not in git yet at least on one side, or no text.
                _ if self.is_same(a.folder, b.folder, path) => continue,
                _ => Vec::new(),
            };
            met.push(Met { path: path.clone(), places });
        }
        Ok(met)
    }

    /// Whether both have the same file there, or neither has one.
    fn is_same(&self, a: &str, b: &str, path: &str) -> bool {
        let read = |folder: &str| {
            let file = Path::new(folder).join(path);
            match fs::symlink_metadata(&file) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_WHOLE => {
                    fs::read(file).ok().map(Some)
                }
                Ok(_) => None,
                Err(_) => Some(None),
            }
        };
        read(a).is_some_and(|one| read(b).is_some_and(|other| one == other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(text: &str) -> Vec<Change> {
        changes_of(text).unwrap()
    }

    #[test]
    fn changes_that_touch_each_other_clash() {
        let a = change("--- a/x\n+++ b/x\n@@ -5 +5 @@ fn\n-five\n+FIVE\n");
        assert_eq!((a[0].at, a[0].goes, a[0].says().as_str()), (4, 1, "line 5"));
        let next = change("@@ -6,2 +6 @@\n-six\n-seven\n+6\n");
        let far = change("@@ -7,2 +7,3 @@\n-seven\n-eight\n+7\n+8\n+9\n");
        assert_eq!(far[0].says(), "lines 7 to 9");
        assert_eq!(meeting(&a, &next).len(), 1, "no line is between them");
        assert!(meeting(&a, &far).is_empty());
        // Behind line 5, which the other one changes, and behind line 6.
        let behind = change("@@ -5,0 +6,2 @@\n+a\n+b\n");
        let later = change("@@ -6,0 +7 @@\n+a\n");
        assert_eq!((behind[0].at, later[0].at), (5, 6));
        assert_eq!((meeting(&a, &behind).len(), meeting(&a, &later).len()), (1, 0));
        // The same on both sides is one change.
        assert!(meeting(&a, &a.clone()).is_empty());
        let other = change("@@ -5 +5 @@\n-five\n+5\n");
        assert_eq!(meeting(&a, &other)[0].1.new, ["5"]);
        assert_eq!(changes_of("Binary files a/x and b/x differ\n"), None);
    }

    #[test]
    fn what_a_program_writes_is_left_out() {
        for path in ["Cargo.lock", "web/package-lock.json", "a/dist/x.js", "x.min.js"] {
            assert!(is_made(path), "{path}");
        }
        for path in ["src/lock.rs", "CHANGELOG.md", "src/distance.rs"] {
            assert!(!is_made(path), "{path}");
        }
    }
}
