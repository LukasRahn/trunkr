//! What a merged pull request leaves to do here, and the way back, against a real git.

mod common;

use std::path::Path;

use common::{Checkout, new_worktree, path, plain, repo, spelled};
use trunkr_git::finish::{Base, Merged, Was};
use trunkr_git::github::Repository;
use trunkr_git::run::{Output, Run, Watch, run_git};

const HUB: &str = "https://github.com/acme/shop.git";

/// git, but for the address of the remote `origin`: it is at GitHub.
fn at_github() -> Run {
    Box::new(|call| {
        if call.args.ends_with(&["remote", "-v"]) {
            let stdout = format!("origin\t{HUB} (fetch)\norigin\t{HUB} (push)\n");
            return Ok(Output { stdout, ..Output::default() });
        }
        run_git(call)
    })
}

/// A repository whose remote took in the branch "fix" as one commit, and one commit more. "fix" is in a
/// worktree, or checked out in the repository's own folder.
fn merged(tmp: &Path, in_worktree: bool) -> (Checkout, String, Merged) {
    let far = tmp.join("far.git");
    plain(tmp, &["init", "-q", "--bare", "-b", "main", path(&far)]);
    let main = Checkout::at(&repo(tmp, "app"), at_github());
    plain(&main.dir, &["remote", "add", "origin", path(&far)]);
    plain(&main.dir, &["push", "-q", "-u", "origin", "main"]);
    let folder = if in_worktree {
        new_worktree(&main.git, &main.at.root, "fix").path
    } else {
        plain(&main.dir, &["checkout", "-q", "-b", "fix"]);
        main.at.root.clone()
    };
    let there = Checkout::at(Path::new(&folder), Box::new(run_git));
    there.write("fix.txt", "one\n");
    there.commit("one");
    there.write("fix.txt", "one\ntwo\n");
    there.commit("two");
    plain(&there.dir, &["push", "-q", "-u", "origin", "fix"]);
    let hub = Checkout::at(&repo(tmp, "hub"), Box::new(run_git));
    plain(&hub.dir, &["remote", "add", "origin", path(&far)]);
    plain(&hub.dir, &["fetch", "-q", "origin"]);
    plain(&hub.dir, &["reset", "-q", "--hard", "origin/main"]);
    plain(&hub.dir, &["merge", "-q", "--squash", "origin/fix"]);
    hub.commit("fix (#1)");
    hub.write("later.txt", "later\n");
    hub.commit("later");
    plain(&hub.dir, &["push", "-q", "origin", "HEAD:main", ":fix"]);
    let head = plain(&there.dir, &["rev-parse", "HEAD"]);
    let repository = Repository::parse(HUB).unwrap();
    (main, folder, Merged { repository, base: "main".into(), head })
}

fn renew(main: &Checkout, merged: &Merged, folder: &str, busy: &[String]) -> Base {
    main.git.renew(&main.at.root, merged, folder, busy, &Watch::default())
}

fn branches(main: &Checkout) -> String {
    plain(&main.dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads"])
}

#[test]
fn a_worktree_goes_and_comes_back_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, folder, merged) = merged(tmp.path(), true);
    let root = main.at.root.clone();
    // Files do not change under an agent at work.
    let busy = renew(&main, &merged, &folder, std::slice::from_ref(&root));
    assert_eq!(busy, Base::Stays("an agent works in it".into()));
    assert!(!main.has("later.txt"));
    assert_eq!(renew(&main, &merged, &folder, &[]), Base::New(2));
    assert!(main.has("later.txt") && main.has("fix.txt"));

    let was = main.git.what_was(&root, &folder).unwrap();
    assert_eq!((was.branch.as_deref(), &was.tip), (Some("fix"), &merged.head));
    let check = main.git.removal_check(&root, &folder).unwrap();
    assert!(check.lost().is_empty() && check.branch == Some(("fix".into(), true)));
    let removed = main.git.remove_worktree(&root, &[], &folder, false).unwrap();
    assert_eq!(removed.branch.as_deref(), Some("fix"));
    assert_eq!(branches(&main), "main");

    main.git.bring_back(&root, &folder, &was, &Watch::default()).unwrap();
    assert_eq!(main.git.what_was(&root, &folder).unwrap(), was, "with what it followed");
    assert_eq!(plain(Path::new(&folder), &["status", "--porcelain"]), "");
    assert!(main.git.repo_at(&folder).is_ok(), "it has the repository's trust");
    // Somebody works there again: another undo takes nothing of it away.
    let new = Path::new(&folder).join("new.txt");
    std::fs::write(&new, "mine\n").unwrap();
    let again = main.git.bring_back(&root, &folder, &was, &Watch::default());
    assert_eq!(again, Err("Something else is in its folder by now".into()));
    assert!(new.exists());
    assert_eq!(branches(&main), "fix\nmain");
}

#[test]
fn the_repository_s_own_folder_goes_back_to_the_base() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, folder, merged) = merged(tmp.path(), false);
    let root = main.at.root.clone();
    // Nobody is on it: the branch moves by itself.
    assert_eq!(renew(&main, &merged, &folder, &[]), Base::New(2));
    assert!(!main.has("later.txt"));
    let was = main.git.what_was(&root, &root).unwrap();
    main.write("notes.txt", "mine\n");
    assert_eq!(main.git.go_to_base(&root, &was, &merged), Ok(true));
    assert_eq!(branches(&main), "main");
    assert!(main.has("later.txt") && main.has("notes.txt"), "what is not committed came along");

    main.git.bring_back(&root, &root, &was, &Watch::default()).unwrap();
    assert_eq!(main.git.what_was(&root, &root).unwrap(), was);
    // With a commit more it is not all taken in, so it stays.
    main.write("more.txt", "more\n");
    main.commit("more");
    let more = main.git.what_was(&root, &root).unwrap();
    assert_eq!(main.git.go_to_base(&root, &more, &merged), Ok(false));
    assert_eq!(branches(&main), "fix\nmain");
    let gone = main.git.bring_back(&root, &root, &was, &Watch::default());
    assert_eq!(gone, Err("There is another branch of its name by now".into()));
}

#[test]
fn a_base_with_commits_of_its_own_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, folder, merged) = merged(tmp.path(), true);
    main.write("own.txt", "own\n");
    main.commit("own");
    let own = Base::Stays("it has commits of its own".into());
    assert_eq!(renew(&main, &merged, &folder, &[]), own);
    let elsewhere = Merged { base: "dev".into(), ..merged.clone() };
    assert_eq!(renew(&main, &elsewhere, &folder, &[]), Base::None);
    assert_ne!(spelled(&main.dir), folder);
    assert_ne!(main.git.what_was(&main.at.root, &folder), Ok(Was::default()));
}
