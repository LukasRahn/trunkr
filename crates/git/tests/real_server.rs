//! A server's git, against a real git: the checkout is on this disk, but the service only knows it by a
//! path that this disk does not have on Windows, so a look past git would not find it.

mod common;

use std::fs;
use std::path::Path;

use trunkr_git::changes::Changes;
use trunkr_git::diff::Side;
use trunkr_git::operation::{Choice, Go, Kind, Resolved};
use trunkr_git::remote::Ended;
use trunkr_git::run::{Call, Failed, Output, Watch, run_git};
use trunkr_git::service::{Disk, Git, NoRepo, NoRoot, RepoAt};
use trunkr_git::ticks::{Ticked, Ticks};
use trunkr_git::trust::ServerTrust;

use common::{filter, new_worktree, plain, real, repo, spelled, trap};

/// `C:/x` as `/c/x`.
fn there(path: &str) -> String {
    match path.split_once(":/") {
        Some((drive, rest)) if cfg!(windows) => format!("/{}/{rest}", drive.to_lowercase()),
        _ => path.to_owned(),
    }
}

/// git with every path of the server's turned into this disk's, and back in what it says.
fn run(drive: &str, call: &Call) -> Result<Output, Failed> {
    let (from, to) = if cfg!(windows) { (there(drive), drive) } else { ("/".into(), "/") };
    let own = |text: &str| match text.strip_prefix(&from) {
        Some(rest) => format!("{to}{rest}"),
        None => text.to_owned(),
    };
    let cwd = own(call.cwd);
    if !Path::new(&cwd).is_dir() {
        return Err(Failed::NoFolder);
    }
    let args: Vec<String> = call.args.iter().map(|arg| own(arg)).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut out = run_git(&Call { args: &args, cwd: &cwd, ..*call })?;
    out.stdout = out.stdout.replace(to, &from);
    out.stderr = out.stderr.replace(to, &from);
    Ok(out)
}

/// The git of a server that has the folder `dir`, and that folder's path there.
fn server(dir: &Path) -> (Git, String) {
    let own = spelled(dir);
    let drive = own.split_inclusive('/').next().unwrap().to_owned();
    let store = ServerTrust::open(None).on("me@box");
    (Git::on_server(Box::new(move |call: &Call| run(&drive, call)), store, "p1"), there(&own))
}

fn trusted(dir: &Path) -> (Git, RepoAt) {
    for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("core.autocrlf", "false")] {
        plain(dir, &["config", key, value]);
    }
    let (git, root) = server(dir);
    trust(&git, &root);
    let at = git.repo_at(&root).unwrap();
    (git, at)
}

fn trust(git: &Git, root: &str) {
    use trunkr_git::service::{PaneRoot, Trust};
    let at = PaneRoot { root: root.to_owned(), reported: false };
    assert_eq!(git.trust(&at, None), Trust::Trusted(root.to_owned()));
}

fn changes(git: &Git, at: &RepoAt) -> Changes {
    git.changes(at, &Watch::default()).unwrap()
}

/// Everything there is, ticked.
fn all(git: &Git, at: &RepoAt) -> Ticked {
    let merging = git.operation(at).unwrap().is_some();
    Ticks::default().of(&changes(git, at), merging)
}

#[test]
fn a_repository_on_a_server_runs_nothing_of_its_own_before_it_is_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let marker = dir.with_file_name("ran");
    plain(&dir, &["config", "filter.evil.clean", &filter(&marker)]);
    trap(&dir, &marker);
    let (git, root) = server(&dir);
    assert_eq!(git.repo_at(&root), Err(NoRepo::Untrusted { root: root.clone() }));
    assert!(!marker.exists(), "the filter ran");
    trust(&git, &root);
    let at = git.repo_at(&format!("{root}/")).unwrap();
    assert_eq!((at.root.as_str(), &at.disk), (root.as_str(), &Disk::Server("p1".into())));
    changes(&git, &at);
    assert!(marker.exists(), "trusted, git runs as it always does");
    assert_eq!(git.repo_at(&format!("{root}/none")), Err(NoRepo::No(NoRoot::NoFolder)));
}

/// As on this disk: git init would keep the config and hooks somebody left, and not say so.
#[test]
fn a_repository_on_a_server_takes_up_no_git_files_somebody_left() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = |name: &str| {
        let dir = tmp.path().join(name);
        fs::create_dir(&dir).unwrap();
        // On a Mac the temporary folder is behind a link.
        real(&dir)
    };
    let (empty, hooks, file) = (folder("empty"), folder("hooks"), folder("file"));
    let (git, root) = server(&empty);
    assert_eq!(git.init(&root), Ok(()));
    assert!(empty.join(".git/HEAD").exists());

    fs::create_dir_all(hooks.join(".git/hooks")).unwrap();
    let (git, root) = server(&hooks);
    assert_eq!(git.init(&root), Err("This folder has git files already".into()));
    assert!(!hooks.join(".git/HEAD").exists());

    fs::write(file.join(".git"), "left\n").unwrap();
    let (git, root) = server(&file);
    assert!(git.init(&root).is_err());
    assert_eq!(fs::read_to_string(file.join(".git")).unwrap(), "left\n");
}

#[test]
fn a_commit_a_diff_and_a_merge_go_through_git_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let (git, at) = trusted(&dir);
    let watch = Watch::default();
    for (name, text) in
        [("new.txt", &b"one\n+two\n\nlast"[..]), ("empty", b""), ("bin", b"a\0b"), ("-", b"dash\n")]
    {
        fs::write(dir.join(name), text).unwrap();
    }
    let new = |path: &str| git.file_diff(&at, &Side::New, path, None, &watch).unwrap();
    let lines: Vec<String> = new("new.txt").rows.into_iter().map(|row| row.text).collect();
    assert_eq!(lines, ["+one", "++two", "+", "+last"]);
    assert_eq!(new("-").rows.len(), 1);
    for (path, note) in
        [("empty", "Empty file"), ("bin", "Binary file"), ("none", "Could not read this file")]
    {
        assert_eq!((new(path).rows.len(), new(path).note), (0, Some(note)), "{path}");
    }
    let shown = changes(&git, &at);
    assert_eq!(git.discard(&at, &shown.entries), Err("Does not work on a server yet".into()));
    assert_eq!(git.stage(&at, &shown.entries, &Watch::default()), Ok(vec![]));
    assert!(git.counts(&at, &changes(&git, &at), &watch).unwrap().staged.len() == 4);
    git.commit(&at, "Four", &all(&git, &at), false, &watch).unwrap();

    // A conflict with `other`: the merge shows, is not over with marks left, and goes back.
    plain(&dir, &["switch", "-qc", "other", "HEAD~"]);
    fs::write(dir.join("a.txt"), "theirs\n").unwrap();
    plain(&dir, &["commit", "-qam", "theirs"]);
    plain(&dir, &["switch", "-q", "main"]);
    fs::write(dir.join("a.txt"), "mine\n").unwrap();
    plain(&dir, &["commit", "-qam", "mine"]);
    assert_eq!(git.operation(&at), Ok(None));
    let merge = || git.merge(&at, "main", "refs/heads/other");
    assert_eq!(merge(), Ok(Ended::Stopped(None)));
    let open = git.operation(&at).unwrap().unwrap();
    assert_eq!(open.kind, Kind::Merge);
    let row = changes(&git, &at).entries.remove(0);
    let resolve = |choice| git.resolve(&at, &row, choice, false);
    assert_eq!(resolve(Choice::Ours), Err("Does not work on a server yet".into()));
    assert_eq!(resolve(Choice::AsItIs), Ok(Resolved::MarksLeft));
    assert_eq!(git.go(&at, &open, Go::Back), Ok((Ended::Done, None)));
    assert_eq!(git.operation(&at), Ok(None));
    merge().unwrap();
    fs::write(dir.join("a.txt"), "mine\n").unwrap();
    assert_eq!(resolve(Choice::AsItIs), Ok(Resolved::Done));
    // It changes no file, and is a commit all the same.
    git.commit(&at, "Merged", &all(&git, &at), false, &watch).unwrap();
    assert_eq!(plain(&dir, &["rev-list", "--count", "--merges", "HEAD"]), "1");
}

/// git itself says what it ignores there: nothing is looked at on this disk.
#[test]
fn an_ignored_file_on_a_server_is_in_the_way_of_a_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let (git, at) = trusted(&dir);
    fs::write(dir.join(".gitignore"), "*.local\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "ignore"]);
    plain(&dir, &["switch", "-qc", "other"]);
    for name in ["keys.local", "more.local", "plain.txt"] {
        fs::write(dir.join(name), "theirs\n").unwrap();
    }
    plain(&dir, &["add", "-f", "."]);
    plain(&dir, &["commit", "-qm", "keys"]);
    plain(&dir, &["switch", "-q", "main"]);
    let branches = git.branches(&at.root).unwrap();
    let other = branches.all.iter().find(|branch| branch.name == "other").unwrap();
    fs::write(dir.join("keys.local"), "mine\n").unwrap();
    assert_eq!(git.switch(&at, other), Err("keys.local is in the way".into()));
    assert_eq!(fs::read_to_string(dir.join("keys.local")).unwrap(), "mine\n");
    fs::remove_file(dir.join("keys.local")).unwrap();
    assert_eq!(git.switch(&at, other), Ok(()));
}

/// git does not look below a repository of its own for what is ignored, and says so with an error.
#[test]
fn a_repository_of_its_own_on_a_server_gives_way_to_a_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let (git, at) = trusted(&dir);
    plain(&dir, &["switch", "-qc", "other"]);
    fs::create_dir(dir.join("lib")).unwrap();
    fs::write(dir.join("lib/a.txt"), "theirs\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "a folder"]);
    plain(&dir, &["switch", "-q", "main"]);
    let tip = plain(&dir, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{},lib", tip.trim());
    plain(&dir, &["update-index", "--add", "--cacheinfo", &entry]);
    plain(&dir, &["commit", "-qm", "its own"]);
    fs::create_dir_all(dir.join("lib")).unwrap();
    let branches = git.branches(&at.root).unwrap();
    let other = branches.all.iter().find(|branch| branch.name == "other").unwrap();
    assert_eq!(git.switch(&at, other), Ok(()));
    assert_eq!(fs::read_to_string(dir.join("lib/a.txt")).unwrap(), "theirs\n");
}

#[test]
fn what_git_is_in_the_middle_of_is_read_from_its_own_words() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let (git, at) = trusted(&dir);
    for text in ["one\n", "two\n"] {
        fs::write(dir.join("a.txt"), text).unwrap();
        plain(&dir, &["commit", "-qam", text]);
    }
    plain(&dir, &["switch", "-qc", "it's", "HEAD~2"]);
    fs::write(dir.join("a.txt"), "mine\n").unwrap();
    // A subject that reads like git's own line is one behind blanks.
    plain(&dir, &["commit", "-qam", "You are currently reverting commit 1234567."]);
    fs::write(dir.join("b.txt"), "more\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "more"]);
    plain(&dir, &["rebase", "main"]);
    let rebase = git.operation(&at).unwrap().unwrap();
    assert_eq!((rebase.kind, rebase.branch.as_deref()), (Kind::Rebase, Some("it's")));
    assert_eq!(rebase.step, Some((1, 2)));
    fs::write(dir.join("a.txt"), "both\n").unwrap();
    plain(&dir, &["add", "."]);
    assert_eq!(git.go(&at, &rebase, Go::On), Ok((Ended::Done, None)));
    for (step, kind) in [("cherry-pick", Kind::CherryPick), ("revert", Kind::Revert)] {
        plain(&dir, &[step, "main~"]);
        let open = git.operation(&at).unwrap().unwrap();
        assert_eq!(open.kind, kind);
        assert!(plain(&dir, &["rev-parse", "main~"]).starts_with(&open.id) && !open.id.is_empty());
        assert_eq!(git.go(&at, &open, Go::Back), Ok((Ended::Done, None)));
    }
}

#[test]
fn a_worktree_on_a_server_is_made_beside_the_repository_and_goes_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    fs::write(dir.join(".gitignore"), "*.log\nnode_modules\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "ignore"]);
    let (git, at) = trusted(&dir);
    // Something is there that git does not know of.
    let kept = dir.with_file_name("app.worktrees");
    fs::create_dir_all(kept.join("feat-x")).unwrap();
    fs::write(kept.join("feat-x").join("f"), "").unwrap();
    let made = new_worktree(&git, &at.root, "feat/x");
    assert_eq!(made.path, format!("{}.worktrees/feat-x-2", at.root));
    assert!(git.is_trusted(&made.path) && !git.is_trusted(&format!("{}.worktrees", at.root)));
    assert_eq!(git.worktrees_stamp(&at.root), None);

    let here = kept.join("feat-x-2");
    fs::write(here.join("own.log"), "x").unwrap();
    fs::create_dir(here.join("node_modules")).unwrap();
    fs::write(here.join("node_modules").join("m.js"), "x").unwrap();
    let check = git.removal_check(&at.root, &made.path).unwrap();
    assert_eq!((check.ignored, check.unknown), (vec!["own.log".to_owned()], false));
    let gone = git.remove_worktree(&at.root, &[], &made.path, false).unwrap();
    assert_eq!((gone.branch.as_deref(), gone.left), (Some("feat/x"), false));
    assert!(!here.exists() && !git.is_trusted(&made.path));
}
