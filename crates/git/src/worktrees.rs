//! Worktree housekeeping: the parse of `git worktree list --porcelain -z`, its rows, what a name
//! typed for a new one means, and the one decision of what a removal runs. No I/O here;
//! [`crate::service`] runs the argv. Nothing is ever removed on its own: from the outside a worktree
//! the user parked looks exactly like one an agent abandoned.

use crate::branches::{Branch, Branches};

/// Every worktree, main first (git documents that order, and [`build_rows`] relies on it). `-z`: a
/// path may hold a newline, which would read as a record of its own.
pub const LIST_ARGS: [&str; 4] = ["worktree", "list", "--porcelain", "-z"];

/// git refuses a tree with untracked files only when it sees them: a repository with
/// `status.showUntrackedFiles=no` would lose them without being asked.
pub(crate) const SHOW_UNTRACKED: [&str; 2] = ["-c", "status.showUntrackedFiles=normal"];

/// The branches merged into HEAD. Asked in the MAIN worktree: a linked worktree's HEAD is its
/// feature branch, against which every other branch looks unmerged. `lstrip=2`, not `:short`: a
/// tag of the same name makes `:short` print `heads/x`.
pub const MERGED_ARGS: [&str; 5] =
    ["for-each-ref", "--format=%(refname:lstrip=2)", "--merged", "HEAD", "refs/heads"];

/// One record of `git worktree list --porcelain -z`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Exactly the string git printed: the only path ever handed back to git.
    pub path: String,
    /// The commit HEAD points at; empty for a bare or stale entry.
    pub head: String,
    /// Short name (git prints `refs/heads/x`); `None` when detached or bare.
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    /// The reason its owner gave, maybe empty.
    pub locked: Option<String>,
    /// git would prune it: its folder, or the `.git` file in it, is gone.
    pub prunable: bool,
}

/// An entry with what else is known of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub entry: Entry,
    /// The repository's own checkout: never removable.
    pub main: bool,
    /// The branch is merged into the main checkout's HEAD, so removing it loses no commit.
    pub merged: bool,
    /// The panes in this worktree's folder or below it. Any = locked.
    pub in_use: Vec<String>,
    /// Its folder is gone. git says so itself (`prunable`) since 2.31; the service looks too.
    pub gone: bool,
}

/// Records of `key [value]` lines, an empty line after each: NUL-ended with `-z`, newline-ended
/// from a git that knows no `-z`. A record starts at its `worktree` line; anything before it, or a
/// key git adds later, is ignored rather than guessed at.
pub fn parse_list(stdout: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut open = false;
    let nul = stdout.contains('\0');
    for raw in stdout.split(if nul { '\0' } else { '\n' }) {
        // With `-z` a path is every byte up to the NUL, a `\r` at its end too.
        let line = if nul { raw } else { raw.strip_suffix('\r').unwrap_or(raw) };
        if line.is_empty() {
            open = false;
            continue;
        }
        let (key, val) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            open = !val.is_empty();
            if open {
                entries.push(Entry { path: val.into(), ..Entry::default() });
            }
            continue;
        }
        let Some(e) = entries.last_mut().filter(|_| open) else { continue };
        match key {
            "HEAD" => e.head = val.into(),
            "branch" => e.branch = Some(val.strip_prefix("refs/heads/").unwrap_or(val).into()),
            "bare" => e.bare = true,
            "detached" => e.detached = true,
            "locked" => e.locked = Some(val.into()),
            // It carries a reason; the flag is what counts.
            "prunable" => e.prunable = true,
            _ => {}
        }
    }
    entries
}

/// One short branch name per line.
pub fn parse_names(stdout: &str) -> Vec<String> {
    stdout.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

/// Two paths as git prints them. Case is folded on every platform: a false match can only mark
/// a row in use, which LOCKS it; a missed one would offer to delete a folder a pane sits in.
pub fn same_path(a: &str, b: &str) -> bool {
    norm(a) == norm(b)
}

fn norm(s: &str) -> String {
    s.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Whether `path` is the folder `dir` or lies inside it, compared as [`same_path`] does.
pub fn within(path: &str, dir: &str) -> bool {
    let (path, dir) = (norm(path), norm(dir));
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// The rows of a listing. `panes` is (pane id, folder) for every pane in a repository. A
/// row is in use by every pane in its folder or below it (a worktree inside a worktree).
pub fn build_rows(entries: Vec<Entry>, merged: &[String], panes: &[(&str, &str)]) -> Vec<Row> {
    let rows = entries.into_iter().enumerate().map(|(i, entry)| {
        let in_use = panes.iter().filter(|(_, at)| within(at, &entry.path));
        Row {
            main: i == 0,
            merged: entry.branch.as_ref().is_some_and(|b| merged.contains(b)),
            in_use: in_use.map(|(id, _)| id.to_string()).collect(),
            gone: entry.prunable,
            entry,
        }
    });
    rows.collect()
}

/// What a removal runs.
#[derive(Debug, PartialEq, Eq)]
pub struct Removal {
    /// git's own string for the worktree, never the caller's.
    pub path: String,
    pub remove_args: Vec<String>,
    /// The branch deleted after it (`git branch -d`), only when merged.
    pub branch: Option<String>,
}

/// The one decision of whether a worktree may go, and its branch with it. The caller re-reads
/// the list from git first, so a stale view cannot slip a removal past these refusals:
/// 1. not listed: removed meanwhile, in a terminal;
/// 2. the main worktree: the repository's own checkout;
/// 3. in use: a pane runs inside it (on Windows the removal would fail half way);
/// 4. another worktree lies in its folder, as an agent that works in one may make them: git would
///    delete that one's files too, and show it as one new folder at most.
///
/// `--force` only when `force` is true: without it git refuses a tree with uncommitted changes,
/// and that refusal is all that stands between an agent's unsaved work and a click. The branch
/// goes only when merged, and with `-d`, so git checks that verdict once more.
pub fn plan_removal(rows: &[Row], path: &str, force: bool) -> Result<Removal, &'static str> {
    // An exact match first: on a case-sensitive filesystem `/repo/A` and `/repo/a` are two
    // worktrees, and the tolerant match would hand a click on one the other's folder.
    let row = rows.iter().find(|r| r.entry.path == path);
    let row = row.or_else(|| rows.iter().find(|r| same_path(&r.entry.path, path)));
    let Some(row) = row else { return Err("That worktree is no longer listed") };
    if row.main {
        return Err("The main worktree cannot be removed");
    }
    if !row.in_use.is_empty() {
        return Err("A pane is running in this worktree");
    }
    let own = &row.entry.path;
    let inside = |r: &Row| within(&r.entry.path, own) && !same_path(&r.entry.path, own);
    if rows.iter().any(|r| !r.gone && inside(r)) {
        return Err("Another worktree is in this folder. Remove that one first");
    }
    let mut remove_args: Vec<String> =
        SHOW_UNTRACKED.iter().chain(&["worktree", "remove"]).map(|a| a.to_string()).collect();
    if force {
        remove_args.push("--force".into());
    }
    remove_args.extend(["--".into(), row.entry.path.clone()]);
    let branch = row.entry.branch.clone().filter(|_| row.merged);
    Ok(Removal { path: row.entry.path.clone(), remove_args, branch })
}

/// Does git's refusal ask for `--force` (`use\s+--force`)? Only the dirty-tree refusal does; a
/// locked worktree asks for `remove -f -f`, and a lock is something its owner lifts.
pub fn removal_needs_force(stderr: &str) -> bool {
    let s = stderr.to_lowercase();
    s.match_indices("use").any(|(i, _)| {
        let rest = &s[i + 3..];
        let after = rest.trim_start();
        after.len() < rest.len() && after.starts_with("--force")
    })
}

/// What the name typed for a new worktree's branch leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Named<'a> {
    New,
    /// There is one of that name, checked out nowhere.
    Local(&'a Branch),
    /// It is checked out in this folder.
    Open(&'a str),
    /// Only a remote has it: `origin`, where several do.
    Remote(&'a Branch),
    /// Beside this one git makes none: of `fix` and `fix/login` it keeps one or the other.
    Barred(&'a Branch),
}

/// `folds`: names that differ only in case are one file there, which is where git keeps a branch
/// ([`crate::service::Git::folds_case`]).
pub fn named<'a>(branches: &'a Branches, name: &str, folds: bool) -> Named<'a> {
    let same = |b: &&Branch| b.remote.is_none() && b.name == name;
    let folded = |b: &&Branch| b.remote.is_none() && b.name.to_lowercase() == name.to_lowercase();
    let all = &branches.all;
    let local = all.iter().find(same).or_else(|| all.iter().find(folded).filter(|_| folds));
    if let Some(local) = local {
        return local.worktree.as_deref().map_or(Named::Local(local), Named::Open);
    }
    let fold = |name: &str| if folds { name.to_lowercase() } else { name.to_owned() };
    let wanted = fold(name);
    let below =
        |one: &str, other: &str| one.strip_prefix(other).is_some_and(|s| s.starts_with('/'));
    let barred = |b: &&Branch| {
        let there = fold(&b.name);
        b.remote.is_none() && (below(&there, &wanted) || below(&wanted, &there))
    };
    if let Some(barred) = all.iter().find(barred) {
        return Named::Barred(barred);
    }
    let remote = |b: &&Branch| b.remote.is_some() && b.name == name;
    let origin = |b: &&Branch| remote(b) && b.remote.as_deref() == Some("origin");
    let remote = all.iter().find(origin).or_else(|| all.iter().find(remote));
    remote.map_or(Named::New, Named::Remote)
}

/// What a new branch can start from: the default one, the one of the folder asked about, then the
/// local and the remote ones, each with the newest commit first.
pub fn bases(branches: &Branches) -> Vec<&Branch> {
    let mut all: Vec<&Branch> = branches.all.iter().collect();
    all.sort_by_key(|b| {
        let first = Some(&b.full) == branches.default.as_ref();
        let second = Some(&b.full) == branches.here.as_ref();
        (!first, !second, b.remote.is_some())
    });
    all
}

/// Whether no branch, here or on a remote, stands in the way of a new one called `name`, also where
/// names that differ only in case are one.
pub fn is_free(branches: &Branches, name: &str) -> bool {
    let taken = |b: &Branch| b.name.to_lowercase() == name.to_lowercase();
    !branches.all.iter().any(taken) && named(branches, name, true) == Named::New
}

/// The branch of a worktree that has no name yet: `work-1`, `work-2` and so on, the first that is no
/// branch and not `used` otherwise (a folder that is still called so).
pub fn free_branch(branches: &Branches, used: impl Fn(&str) -> bool) -> String {
    let mut n = 1;
    loop {
        let name = format!("work-{n}");
        if !used(&name) && is_free(branches, &name) {
            return name;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(remote: Option<&str>, name: &str, worktree: Option<&str>) -> Branch {
        let folder = remote.map_or("heads".to_owned(), |remote| format!("remotes/{remote}"));
        Branch {
            full: format!("refs/{folder}/{name}"),
            name: name.into(),
            remote: remote.map(str::to_owned),
            id: "1a2b".into(),
            upstream: None,
            upstream_remote: None,
            push: None,
            push_remote: None,
            worktree: worktree.map(str::to_owned),
            when: 0,
        }
    }

    #[test]
    fn a_typed_name_opens_the_branch_there_is_or_makes_one() {
        let all = vec![
            branch(Some("fork"), "fix", None),
            branch(None, "main", Some("/repo")),
            branch(Some("origin"), "main", None),
            branch(Some("origin"), "fix", None),
            branch(Some("fork"), "far", None),
            branch(None, "Old", None),
        ];
        let branches = Branches { all, ..Branches::default() };
        let all = &branches.all;
        assert_eq!(named(&branches, "main", true), Named::Open("/repo"));
        assert_eq!(named(&branches, "Old", true), Named::Local(&all[5]));
        assert_eq!(named(&branches, "fix", true), Named::Remote(&all[3]), "origin comes first");
        assert_eq!(named(&branches, "far", true), Named::Remote(&all[4]));
        assert_eq!(named(&branches, "origin/fix", true), Named::New);
        // By the rule of the disk the repository is on, not of this one.
        assert_eq!(named(&branches, "old", true), Named::Local(&all[5]));
        assert_eq!(named(&branches, "old", false), Named::New);
        assert_eq!(named(&branches, "main/x", true), Named::Barred(&all[1]));
        assert_eq!(named(&branches, "Main/x", true), Named::Barred(&all[1]));
        assert_eq!(named(&branches, "Main/x", false), Named::New);
        assert_eq!(named(&branches, "main-x", true), Named::New);
    }

    #[test]
    fn a_new_branch_starts_from_the_default_one_unless_another_is_picked() {
        let all = vec![
            branch(Some("origin"), "new", None),
            branch(None, "fix", None),
            branch(None, "dev", Some("/repo")),
            branch(Some("origin"), "main", None),
        ];
        let here = Some("refs/heads/dev".to_owned());
        let default = Some("refs/remotes/origin/main".to_owned());
        let branches = Branches { all, here, default };
        let names: Vec<_> = bases(&branches).iter().map(|b| b.full.as_str()).collect();
        let origin = ["refs/remotes/origin/main", "refs/remotes/origin/new"];
        assert_eq!(names, [origin[0], "refs/heads/dev", "refs/heads/fix", origin[1]]);
        assert!(bases(&Branches::default()).is_empty());
    }

    #[test]
    fn a_worktree_without_a_name_gets_the_first_free_number() {
        let taken = |names: &[&str]| Branches {
            all: names.iter().map(|name| branch(None, name, None)).collect(),
            ..Branches::default()
        };
        assert_eq!(free_branch(&Branches::default(), |_| false), "work-1");
        assert_eq!(free_branch(&taken(&["Work-1", "work-3"]), |_| false), "work-2");
        // The folder of one whose branch was renamed since, and a branch only a remote has.
        assert_eq!(free_branch(&taken(&["fix-login"]), |name| name == "work-1"), "work-2");
        let far = Branches { all: vec![branch(Some("fork"), "work-1", None)], ..taken(&[]) };
        assert_eq!(free_branch(&far, |_| false), "work-2");
    }

    /// Real output of git 2.52 on Windows: forward slashes even there.
    const LIST: &str = "worktree C:/Users/x/Trunkr\n\
        HEAD a306ec2af10feeb0241d621f32f3b4caf884dddb\n\
        branch refs/heads/develop\n\
        \n\
        worktree C:/Users/x/Trunkr.worktrees/mani-fix-auth\n\
        HEAD 2c353b193e2dc4539ac95da469e6ae154082a1e2\n\
        branch refs/heads/mani/fix-auth\n\n";

    fn rows(merged: &[&str], panes: &[(&str, &str)]) -> Vec<Row> {
        let list = "worktree /repo\nHEAD aaa\nbranch refs/heads/develop\n\n\
            worktree /repo.worktrees/done\nHEAD bbb\nbranch refs/heads/mani/done\n\n\
            worktree /repo.worktrees/open\nHEAD ccc\nbranch refs/heads/mani/open\n\n\
            worktree /repo.worktrees/detached\nHEAD ddd\ndetached\n";
        let merged: Vec<String> = merged.iter().map(|m| m.to_string()).collect();
        build_rows(parse_list(list), &merged, panes)
    }

    fn plan(rows: &[Row], path: &str, force: bool) -> Removal {
        plan_removal(rows, path, force).unwrap()
    }

    #[test]
    fn parses_the_records_main_first_without_refs_heads() {
        let e = parse_list(LIST);
        assert_eq!(e.len(), 2);
        let first = Entry {
            path: "C:/Users/x/Trunkr".into(),
            head: "a306ec2af10feeb0241d621f32f3b4caf884dddb".into(),
            branch: Some("develop".into()),
            ..Entry::default()
        };
        assert_eq!(e[0], first);
        assert_eq!(e[1].path, "C:/Users/x/Trunkr.worktrees/mani-fix-auth");
        assert_eq!(e[1].branch.as_deref(), Some("mani/fix-auth"));
    }

    #[test]
    fn carries_the_flags_with_or_without_a_reason() {
        let e = parse_list(
            "worktree /repo\nbare\n\n\
             worktree /wt/a\nHEAD abc\ndetached\n\n\
             worktree /wt/b\nHEAD def\nbranch refs/heads/b\nlocked because I said so\n\n\
             worktree /wt/c\nHEAD ghi\nbranch refs/heads/c\nprunable gitdir points elsewhere\n",
        );
        let flags: Vec<_> =
            e.iter().map(|x| (x.bare, x.detached, x.locked.as_deref(), x.prunable)).collect();
        let expected = [
            (true, false, None, false),
            (false, true, None, false),
            (false, false, Some("because I said so"), false),
            (false, false, None, true),
        ];
        assert_eq!(flags, expected);
        assert_eq!((e[0].branch.as_deref(), e[1].branch.as_deref()), (None, None));
    }

    #[test]
    fn survives_crlf_and_ignores_lines_before_the_first_record() {
        let e = parse_list("HEAD deadbeef\r\nworktree /repo\r\nbranch refs/heads/main\r\n\r\n");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].path.as_str(), e[0].branch.as_deref()), ("/repo", Some("main")));
        assert!(parse_list("").is_empty() && parse_list("\n\n").is_empty());
    }

    #[test]
    fn with_z_a_path_may_hold_a_newline_or_end_in_cr() {
        let list = "worktree /repo\0HEAD aaa\0branch refs/heads/main\0\0\
            worktree /x\nworktree /victim\0HEAD bbb\0branch refs/heads/b\0\0\
            worktree /cr\r\0HEAD ccc\0detached\0\0";
        let e = parse_list(list);
        let paths: Vec<&str> = e.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/repo", "/x\nworktree /victim", "/cr\r"]);
        assert_eq!((e[1].branch.as_deref(), e[2].detached), (Some("b"), true));
    }

    #[test]
    fn a_path_that_looks_like_an_option_goes_after_the_end_of_options() {
        let list = "worktree /repo\nHEAD a\nbranch refs/heads/main\n\n\
            worktree --force\nHEAD b\nbranch refs/heads/x\n";
        let rows = build_rows(parse_list(list), &[], &[]);
        let tail = &plan(&rows, "--force", false).remove_args[SHOW_UNTRACKED.len()..];
        assert_eq!(tail, ["worktree", "remove", "--", "--force"]);
    }

    #[test]
    fn reads_one_merged_branch_per_line() {
        let merged = parse_names("develop\nmaster\n\n  feat/x  \n");
        assert_eq!(merged, ["develop", "master", "feat/x"]);
    }

    #[test]
    fn the_argv_lists_porcelain_and_asks_for_merged_branches_against_head() {
        assert_eq!(LIST_ARGS, ["worktree", "list", "--porcelain", "-z"]);
        let merged =
            ["for-each-ref", "--format=%(refname:lstrip=2)", "--merged", "HEAD", "refs/heads"];
        assert_eq!(MERGED_ARGS, merged);
    }

    #[test]
    fn only_the_first_row_is_main_and_merged_comes_from_the_branch_set() {
        let r = rows(&["mani/done"], &[]);
        assert_eq!(r.iter().map(|r| r.main).collect::<Vec<_>>(), [true, false, false, false]);
        assert_eq!(r.iter().map(|r| r.merged).collect::<Vec<_>>(), [false, true, false, false]);
    }

    #[test]
    fn a_row_is_in_use_by_any_pane_whose_root_it_is_in_any_spelling() {
        let panes = [("p1", "/repo.worktrees/open"), ("p2", "/repo"), ("p3", "/somewhere/else")];
        let r = rows(&["mani/done"], &panes);
        assert_eq!(r[0].in_use, ["p2"]);
        assert!(r[1].in_use.is_empty());
        assert_eq!(r[2].in_use, ["p1"]);
        let r = rows(&[], &[("p1", r"\REPO.worktrees\Open\")]);
        assert_eq!(r[2].in_use, ["p1"]);
        // A folder below a worktree's root; a sibling that only starts alike is not.
        let r = rows(&[], &[("a1", r"\repo.worktrees\done\src"), ("a2", "/repo.worktrees/done-2")]);
        assert_eq!(r[1].in_use, ["a1"]);
        assert!(r[0].in_use.is_empty() && r[2].in_use.is_empty());
    }

    #[test]
    fn the_main_worktree_a_used_one_and_an_unlisted_one_are_refused() {
        let main = Err("The main worktree cannot be removed");
        assert_eq!(plan_removal(&rows(&["develop"], &[]), "/repo", true), main);
        let used = rows(&["mani/done"], &[("p1", "/repo.worktrees/done")]);
        let busy = Err("A pane is running in this worktree");
        assert_eq!(plan_removal(&used, "/repo.worktrees/done", false), busy);
        assert_eq!(plan_removal(&used, "/repo.worktrees/done", true), busy);
        let gone = Err("That worktree is no longer listed");
        assert_eq!(plan_removal(&rows(&[], &[]), "/repo.worktrees/gone", false), gone);
    }

    #[test]
    fn a_worktree_with_another_one_in_its_folder_is_refused() {
        let list = "worktree /repo\nHEAD a\nbranch refs/heads/main\n\n\
            worktree /wt/one\nHEAD b\nbranch refs/heads/one\n\n\
            worktree /wt/one/agents/two\nHEAD c\nbranch refs/heads/two\n\n\
            worktree /wt/one-more\nHEAD d\nbranch refs/heads/more\n";
        let mut rows = build_rows(parse_list(list), &[], &[]);
        let nested = Err("Another worktree is in this folder. Remove that one first");
        assert_eq!(plan_removal(&rows, "/wt/one", true), nested);
        plan(&rows, "/wt/one/agents/two", false);
        plan(&rows, "/wt/one-more", false);
        rows[2].gone = true;
        plan(&rows, "/wt/one", false);
    }

    #[test]
    fn force_only_when_asked_and_the_branch_only_when_merged() {
        let r = rows(&["mani/done"], &[]);
        let done = plan(&r, "/repo.worktrees/done", false);
        let args = |rest: &[&'static str]| [&SHOW_UNTRACKED[..], rest].concat();
        assert_eq!(done.remove_args, args(&["worktree", "remove", "--", "/repo.worktrees/done"]));
        assert_eq!(done.branch.as_deref(), Some("mani/done"));
        let forced = plan(&r, "/repo.worktrees/done", true);
        let force = args(&["worktree", "remove", "--force", "--", "/repo.worktrees/done"]);
        assert_eq!(forced.remove_args, force);
        // Force-removing an unmerged tree keeps its branch, and so does a detached one.
        assert_eq!(plan(&r, "/repo.worktrees/open", true).branch, None);
        assert_eq!(plan(&r, "/repo.worktrees/detached", false).branch, None);
    }

    #[test]
    fn git_gets_its_own_path_string_and_the_exact_row_wins() {
        let r = rows(&["mani/done"], &[]);
        assert_eq!(plan(&r, r"\REPO.worktrees\Done", false).path, "/repo.worktrees/done");
        let list = "worktree /repo\nHEAD aaa\nbranch refs/heads/develop\n\n\
            worktree /repo.worktrees/A\nHEAD bbb\nbranch refs/heads/upper\n\n\
            worktree /repo.worktrees/a\nHEAD ccc\nbranch refs/heads/lower\n";
        let r = build_rows(parse_list(list), &["upper".into(), "lower".into()], &[]);
        let lower = plan(&r, "/repo.worktrees/a", false);
        assert_eq!(lower.path, "/repo.worktrees/a");
        assert_eq!(lower.branch.as_deref(), Some("lower"));
        let upper = plan(&r, "/repo.worktrees/A", false);
        assert_eq!(upper.path, "/repo.worktrees/A");
        assert_eq!(upper.branch.as_deref(), Some("upper"));
    }

    #[test]
    fn only_the_dirty_tree_refusal_asks_for_force() {
        let dirty = "fatal: '/r/x' contains modified or untracked files, use --force to delete it";
        assert!(removal_needs_force(dirty));
        let locked = "fatal: '/r/x' is a locked working tree, use 'remove -f -f' to override";
        assert!(!removal_needs_force(locked));
        let forced_name = "fatal: '/r/mani-force-fix' is a locked working tree, use 'remove -f -f'";
        assert!(!removal_needs_force(forced_name));
        assert!(!removal_needs_force("fatal: not a git repository") && !removal_needs_force(""));
    }
}
