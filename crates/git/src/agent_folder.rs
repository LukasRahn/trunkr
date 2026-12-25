//! What the folder a pane's agent works in is to its tab (#398, #823), and whose memory Claude
//! Code keeps for a folder (#280), read from the file system alone. The folder comes from the agent
//! or another device and is not trusted, so no git runs there (#271): a repository is a `.git`
//! entry, a linked worktree a `.git` file whose `gitdir:` names a `worktrees` folder, as git writes
//! them.

use std::fs;
use std::path::{Component, Path, PathBuf};

use trunkr_core::home::same_path;
use trunkr_core::path_links::{is_network_path, is_under};

/// Whether `cwd`, the agent's folder, is worth asking about to `root`, the tab's folder (`None`:
/// the tab has no folder of its own): a repository other than the tab's, where the workspace
/// could follow it. Not a path that is not an existing local folder, the tab's own folder, a
/// folder that is no repository root, the tab's own repository (its main checkout, a submodule
/// of it), nor a linked worktree of any repository: that is where an agent works, not the user
/// (#823). A repository inside `root` is offered: "make a folder here a repository" is how an
/// agent starts a new one.
pub fn offer(cwd: &str, root: Option<&str>) -> bool {
    let dir = Path::new(cwd);
    let own = root.is_some_and(|r| same_path(cwd, r, cfg!(windows)));
    if own || !dir.is_absolute() || is_network_path(cwd) || !dir.is_dir() {
        return false;
    }
    let Some((common, false)) = repository_at(dir) else { return false };
    let Some(tab) = root.and_then(repository_of) else { return true };
    !is_under(&slashed(&common), &slashed(&tab))
}

/// The linked worktree of the repository on `root` that `folder` lies in: git may not have listed it
/// yet, an agent made it a second ago. `None` for anything else.
pub fn worktree_of(folder: &str, root: &str) -> Option<PathBuf> {
    let dir = Path::new(folder);
    if is_network_path(folder) || !dir.is_absolute() {
        return None;
    }
    let top = dir.ancestors().find(|a| fs::symlink_metadata(a.join(".git")).is_ok())?;
    let (common, linked) = repository_at(top)?;
    (linked && repository_of(root)? == common).then(|| top.to_path_buf())
}

/// `folder` as it reads below the one of `checkouts` it lies in, the deepest one: the same folder can
/// be spelled through a link or a junction, by a short name or on a drive that stands for a folder,
/// and the checkouts can be too. `None`: it is in none of them.
pub fn spelled_in(folder: &str, checkouts: &[String]) -> Option<PathBuf> {
    let real = |path: &str| (!is_network_path(path)).then(|| crate::preflight::real(path.as_ref()));
    let folder = real(folder)?;
    let around = checkouts.iter().filter_map(|checkout| {
        let own = real(checkout)?;
        let rest = folder.strip_prefix(&own).ok()?;
        // Joined with nothing it would end in a separator.
        let whole = rest.as_os_str().is_empty();
        let at = Path::new(checkout);
        Some((own.as_os_str().len(), if whole { at.to_path_buf() } else { at.join(rest) }))
    });
    around.max_by_key(|(len, _)| *len).map(|(_, spelled)| spelled)
}

/// The common git folder of the repository `root` lies in: that of the nearest folder at or
/// above it with a `.git` entry, as git's own search stops there.
fn repository_of(root: &str) -> Option<PathBuf> {
    if is_network_path(root) {
        return None;
    }
    let top = Path::new(root).ancestors().find(|a| fs::symlink_metadata(a.join(".git")).is_ok())?;
    repository_at(top).map(|(common, _)| common)
}

/// The repository whose `.git` entry is in `dir`: its common git folder as a real path (the main
/// checkout's for a linked worktree, a submodule's own), and whether `dir` is a linked worktree.
fn repository_at(dir: &Path) -> Option<(PathBuf, bool)> {
    let dot = dir.join(".git");
    let meta = fs::symlink_metadata(&dot).ok()?;
    if meta.is_dir() {
        return Some((dot.canonicalize().ok()?, false));
    }
    if !meta.is_file() {
        return None;
    }
    // Where a `.git` file points is the folder's choice: a share there would get the user's
    // login on Windows, so it is followed only as the root probe's look reads it (#271).
    let target = crate::preflight::walk(dir).ok()??.canonicalize().ok()?;
    let parent = target.parent()?;
    match parent.file_name() {
        Some(name) if name == "worktrees" => Some((parent.parent()?.to_path_buf(), true)),
        _ => Some((target, false)),
    }
}

fn slashed(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// The checkout whose memory Claude Code keeps for a session started in `folder` (#280), found as
/// Claude Code 2.1.332 finds its canonical git root: the folder that holds the nearest `.git` entry
/// at or above it (`folder` itself when there is none); for a linked worktree whose back-link names
/// it, its main checkout, or a bare repository's folder. As written, never `canonicalize`'s
/// spelling (on Windows `\\?\`, the disk's case, mapped drives resolved). `None` where it is not
/// read here, and the bucket waits: not an absolute local folder, a `..` in it, a link or junction
/// on the way, a `.git` file [`crate::preflight::walk`] refuses.
// shortcut: Claude Code starts from the real path of its folder (links resolved) and folds a
// repository's checkout to NFC; a folder behind a link, and a non-ASCII checkout written
// decomposed, wait for good. Take the real path where the real-run check (#280 step 6) shows how
// Claude Code spells it on each system.
pub fn checkout_of(folder: &str) -> Option<PathBuf> {
    let dir = Path::new(folder);
    let plain = !dir.components().any(|c| c == Component::ParentDir);
    if is_network_path(folder) || !dir.is_absolute() || !plain || !dir.is_dir() {
        return None;
    }
    // Behind a link, the name written could match a memory folder Claude Code no longer reads.
    let link = |a: &Path| fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink());
    if dir.ancestors().any(link) {
        return None;
    }
    // Anything else called `.git` (a FIFO) is passed by, as Claude Code's search does.
    let entry = |a: &Path| {
        let meta = fs::symlink_metadata(a.join(".git")).ok()?;
        (meta.is_dir() || meta.is_file() || meta.is_symlink()).then_some(meta)
    };
    let Some((top, meta)) = dir.ancestors().find_map(|a| Some((a, entry(a)?))) else {
        return Some(dir.to_path_buf());
    };
    if !meta.is_file() {
        return Some(top.to_path_buf());
    }
    // Where the `.git` file points is the folder's choice: read only as the root probe's look
    // reads it, and refused there, not read at all.
    let (git_dir, common) = crate::preflight::walk_dirs(top).ok()??;
    Some(linked_checkout(top, &git_dir, &common).unwrap_or_else(|| top.to_path_buf()))
}

/// The main checkout of the linked worktree `top`, whose `.git` file names `git_dir`, or `None`
/// where Claude Code takes `top` itself: a submodule, a worktree moved by hand (its back-link names
/// another folder), a bare repository holding a `.git` of its own. Claude Code's two checks
/// compare as it does: the git folder lies in `<common>/worktrees`, compared exactly; the back-link
/// names `top`'s `.git`, compared as `path_links` compares paths (Claude Code resolves both
/// sides). Nothing is followed but what `preflight` checked: only files directly in folders it
/// walked are read or looked at, and the back-link is compared as text.
fn linked_checkout(top: &Path, git_dir: &Path, common: &Path) -> Option<PathBuf> {
    // The walk joined a relative `gitdir:` to `top`'s real path: spelt from `top` as written.
    let real_top = crate::preflight::real(top);
    let respell = |p: &Path| fold(&p.strip_prefix(&real_top).map_or(p.into(), |r| top.join(r)));
    let (git_dir, common) = (respell(git_dir), respell(common));
    if slashed(git_dir.parent()?) != slashed(&common.join("worktrees")) {
        return None;
    }
    let back = crate::preflight::pointer(&git_dir.join("gitdir"), "").ok()?;
    let back = back.trim();
    // On Unix a backslash is part of a name, and Claude Code reads no such path.
    let raw = [top, &git_dir, &common].map(|p| p.to_string_lossy().contains('\\'));
    if !cfg!(windows) && (raw.contains(&true) || back.contains('\\')) {
        return None;
    }
    let back = slashed(&fold(&git_dir.join(back)));
    let names_top = |t: &Path| {
        let t = slashed(&t.join(".git"));
        is_under(&back, &t) && is_under(&t, &back)
    };
    if !names_top(top) && !names_top(&real_top) {
        return None;
    }
    if common.file_name().is_some_and(|n| n == ".git") {
        return common.parent().map(Path::to_path_buf);
    }
    let holds_dot_git = fs::symlink_metadata(common.join(".git")).is_ok();
    (!holds_dot_git).then_some(common)
}

/// `p` with `.` and `..` folded as text, as Node's `path.resolve` folds them.
fn fold(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in p.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            part => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The temp folder's real path, as git writes one: macOS's lies behind the link `/var`.
    fn real(tmp: &tempfile::TempDir) -> PathBuf {
        let real = tmp.path().canonicalize().unwrap();
        let verbatim = real.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from);
        verbatim.unwrap_or(real)
    }

    fn text(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// A folder with a `.git` folder.
    fn repo(at: &Path) -> PathBuf {
        fs::create_dir_all(at.join(".git").join("worktrees")).unwrap();
        at.to_path_buf()
    }

    /// A folder with a `.git` file pointing at `gitdir`, which exists, as git makes it.
    fn linked(at: &Path, gitdir: &str) -> PathBuf {
        fs::create_dir_all(at).unwrap();
        fs::create_dir_all(at.join(gitdir)).unwrap();
        fs::write(at.join(".git"), format!("gitdir: {gitdir}\n")).unwrap();
        at.to_path_buf()
    }

    #[test]
    fn another_repository_is_offered_beside_or_inside_the_tab_but_not_the_tab_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let beside = repo(&base.join("new-repo"));
        let inside = repo(&root.join("tools").join("new-repo"));
        let r = text(&root);
        assert!(offer(&text(&beside), Some(&r)));
        assert!(offer(&text(&inside), Some(&r)));
        assert!(!offer(&r, Some(&r)), "the tab's own folder");
        assert!(!offer(&format!("{r}/"), Some(&r)), "spelt with a trailing separator");
        // A tab in no folder of its own: any repository.
        assert!(offer(&text(&beside), None));
    }

    #[test]
    fn a_worktree_is_told_from_the_repositorys_own_folder_and_from_another_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let gitdir = |root: &Path| text(&root.join(".git").join("worktrees").join("fix"));
        let inside = linked(&root.join(".claude").join("worktrees").join("fix"), &gitdir(&root));
        let beside = linked(&base.join("fix"), &gitdir(&root));
        let below = beside.join("src");
        fs::create_dir_all(&below).unwrap();
        let of = |folder: &Path| worktree_of(&text(folder), &text(&root));
        assert_eq!(of(&inside), Some(inside.clone()));
        assert_eq!(of(&beside), Some(beside.clone()));
        assert_eq!(of(&below), Some(beside));
        fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(of(&root.join("src")), None, "the main checkout");
        assert_eq!(of(&base), None, "no repository");
        let other = repo(&base.join("other"));
        assert_eq!(of(&linked(&base.join("theirs"), &gitdir(&other))), None);
    }

    #[test]
    fn a_folder_reads_as_the_checkout_around_it_is_spelled() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let (shop, fix) = (base.join("shop"), base.join("shop").join("trees").join("fix"));
        fs::create_dir_all(fix.join("src")).unwrap();
        let checkouts = [text(&shop), text(&fix)];
        let of = |folder: &Path| spelled_in(&text(folder), &checkouts);
        assert_eq!(of(&fix.join("src")), Some(fix.join("src")), "the deepest one");
        assert_eq!(of(&fix), Some(fix.clone()));
        assert_eq!(of(&base), None);
        // Through a link, on either side.
        let link = base.join("link");
        link_dir(&link, &shop);
        let through = link.join("trees").join("fix");
        assert_eq!(of(&through), Some(fix.clone()));
        let linked = [text(&link), text(&through)];
        assert_eq!(spelled_in(&text(&fix.join("src")), &linked), Some(through.join("src")));
        assert_eq!(spelled_in(&text(&shop), &linked), Some(link));
    }

    #[test]
    fn a_folder_that_is_no_repository_root_is_not_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let plain = base.join("plain");
        fs::create_dir_all(&plain).unwrap();
        let sub = root.join("src");
        fs::create_dir_all(&sub).unwrap();
        assert!(!offer(&text(&plain), Some(&text(&root))));
        assert!(!offer(&text(&sub), None));
        assert!(!offer(&text(&base.join("gone")), None));
        assert!(!offer("relative/repo", None));
        assert!(!offer(r"\\server\share\repo", None));
        let broken = base.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(".git"), "gitdir: /nowhere/at/all\n").unwrap();
        assert!(!offer(&text(&broken), None), "a .git file naming nothing");
    }

    #[test]
    fn a_worktree_is_not_offered_whatever_repository_it_is_of() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let gitdir = |name: &str| text(&root.join(".git").join("worktrees").join(name));
        let inside = linked(&root.join(".claude").join("worktrees").join("fix"), &gitdir("fix"));
        let beside = linked(&base.join("app-feature"), &gitdir("app-feature"));
        let r = text(&root);
        assert!(!offer(&text(&inside), Some(&r)));
        assert!(!offer(&text(&beside), Some(&r)));
        // A relative `gitdir:` (`worktree.useRelativePaths`).
        let relative = linked(&base.join("app-rel"), "../app/.git/worktrees/app-rel");
        assert!(!offer(&text(&relative), Some(&r)));
        // From a tab on one of its worktrees, another one of the repository.
        assert!(!offer(&text(&beside), Some(&text(&inside))));
        // Another repository's, and any from a tab in no folder of its own.
        let foreign = repo(&base.join("other"));
        let of_other = text(&foreign.join(".git").join("worktrees").join("w"));
        let worktree_of_other = linked(&base.join("w"), &of_other);
        assert!(!offer(&text(&worktree_of_other), Some(&r)));
        assert!(!offer(&text(&inside), None));
    }

    #[test]
    fn the_tabs_own_repository_is_not_offered_from_wherever_the_tab_stands_in_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let gitdir = text(&root.join(".git").join("worktrees").join("fix"));
        let worktree = linked(&root.join(".claude").join("worktrees").join("fix"), &gitdir);
        let r = text(&root);
        // A tab in a subfolder of it, and one on a worktree of it: the main checkout is theirs.
        assert!(!offer(&r, Some(&text(&src))));
        assert!(!offer(&r, Some(&text(&worktree))));
    }

    #[test]
    fn a_submodule_of_the_tabs_repository_and_a_share_are_not_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let modules = text(&root.join(".git").join("modules").join("sub"));
        let submodule = linked(&root.join("sub"), &modules);
        let r = text(&root);
        assert!(!offer(&text(&submodule), Some(&r)));
        // A share is never looked at: Windows would hand it the login.
        let share = base.join("share");
        fs::create_dir_all(&share).unwrap();
        fs::write(share.join(".git"), "gitdir: //server/share/x\n").unwrap();
        assert!(!offer(&text(&share), Some(&r)));
    }

    #[cfg(unix)]
    #[test]
    fn a_dot_git_file_through_a_link_is_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        // Followed, this would be another repository, which is offered.
        let foreign = repo(&base.join("other"));
        let link = base.join("lnk");
        std::os::unix::fs::symlink(&foreign, &link).unwrap();
        let through = linked(&base.join("w"), &text(&link.join(".git")));
        assert!(!offer(&text(&through), Some(&text(&root))));
    }

    /// A linked worktree at `at` of the repository whose common folder is `common`, as `git
    /// worktree add` makes it: a `.git` file naming `<common>/worktrees/<name>`, and there
    /// `commondir` and the back-link `gitdir`. `relative`: both written relative
    /// (`worktree.useRelativePaths`).
    fn worktree(common: &Path, at: &Path, relative: Option<(&str, &str)>) -> PathBuf {
        let name = at.file_name().unwrap();
        let git_dir = common.join("worktrees").join(name);
        fs::create_dir_all(&git_dir).unwrap();
        fs::create_dir_all(at).unwrap();
        let (to_git_dir, back) = match relative {
            Some((to_git_dir, back)) => (to_git_dir.to_owned(), back.to_owned()),
            None => (text(&git_dir), text(&at.join(".git"))),
        };
        fs::write(at.join(".git"), format!("gitdir: {to_git_dir}\n")).unwrap();
        fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        fs::write(git_dir.join("gitdir"), format!("{back}\n")).unwrap();
        at.to_path_buf()
    }

    fn checkout(folder: &Path) -> Option<String> {
        checkout_of(&text(folder)).map(|p| slashed(&p))
    }

    fn s(p: &Path) -> Option<String> {
        Some(slashed(p))
    }

    #[test]
    fn the_checkout_is_the_folder_holding_the_nearest_dot_git() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let deep = root.join("src").join("deep");
        fs::create_dir_all(&deep).unwrap();
        let plain = base.join("plain").join("sub");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(checkout(&root), s(&root));
        assert_eq!(checkout(&deep), s(&root), "a folder inside a repository");
        assert_eq!(checkout(&plain), s(&plain), "no repository: the folder itself");
        // A repository inside another is its own.
        let inner = repo(&deep.join("inner"));
        assert_eq!(checkout(&inner), s(&inner));
    }

    #[test]
    fn a_linked_worktree_is_its_main_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let common = root.join(".git");
        let inside = worktree(&common, &root.join(".claude").join("worktrees").join("fix"), None);
        let beside = worktree(&common, &base.join("app-feature"), None);
        assert_eq!(checkout(&inside), s(&root));
        assert_eq!(checkout(&beside), s(&root));
        let sub = beside.join("crates");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(checkout(&sub), s(&root), "a folder inside a worktree");
        // `worktree.useRelativePaths`: both pointers relative.
        let rel = Some(("../app/.git/worktrees/app-rel", "../../../../app-rel/.git"));
        let relative = worktree(&common, &base.join("app-rel"), rel);
        assert_eq!(checkout(&relative), s(&root));
    }

    #[test]
    fn a_bare_repositorys_worktree_is_the_repository_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let bare = base.join("app.git");
        fs::create_dir_all(bare.join("worktrees")).unwrap();
        let main = worktree(&bare, &base.join("main"), None);
        assert_eq!(checkout(&main), s(&bare));
        // One that holds a `.git` of its own is not taken for it.
        fs::create_dir_all(bare.join(".git")).unwrap();
        assert_eq!(checkout(&main), s(&main));
    }

    #[test]
    fn a_moved_worktree_a_submodule_and_a_separate_git_dir_are_their_own() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let common = root.join(".git");
        // Moved by hand: the back-link still names where it was.
        let moved = worktree(&common, &base.join("old"), None);
        let now = base.join("moved");
        fs::rename(&moved, &now).unwrap();
        assert_eq!(checkout(&now), s(&now));
        // A submodule's git folder has no `commondir` and lies in `modules`.
        let modules = text(&common.join("modules").join("sub"));
        let submodule = linked(&root.join("sub"), &modules);
        assert_eq!(checkout(&submodule), s(&submodule));
        // `git init --separate-git-dir`.
        let separate = linked(&base.join("sep"), &text(&base.join("store")));
        assert_eq!(checkout(&separate), s(&separate));
        // A git folder outside `worktrees`, its `commondir` and back-link as a worktree's.
        let odd = linked(&base.join("odd"), &text(&common.join("elsewhere").join("odd")));
        let odd_git = common.join("elsewhere").join("odd");
        fs::write(odd_git.join("commondir"), "../..\n").unwrap();
        fs::write(odd_git.join("gitdir"), format!("{}\n", text(&odd.join(".git")))).unwrap();
        assert_eq!(checkout(&odd), s(&odd));
    }

    #[test]
    fn the_checkout_is_spelt_as_the_folder_was() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        let deep = root.join("src");
        fs::create_dir_all(&deep).unwrap();
        // A worktree whose `.git` file is relative: spelt from the folder, not from its real path.
        let rel = Some(("../app/.git/worktrees/wt", "../../../../wt/.git"));
        let wt = worktree(&root.join(".git"), &base.join("wt"), rel);
        if cfg!(windows) {
            // Windows ignores case; Claude Code names the memory folder after the folder it was
            // given, in that case.
            let lower = |p: &Path| text(p).to_lowercase();
            let want = Some(slashed(&root).to_lowercase());
            assert_eq!(checkout_of(&lower(&deep)).map(|p| slashed(&p)), want);
            assert_eq!(checkout_of(&lower(&wt)).map(|p| slashed(&p)), want);
        } else {
            assert_eq!(checkout(&deep), s(&root));
            assert_eq!(checkout(&wt), s(&root));
        }
    }

    /// A link (Unix) or junction (Windows) at `link` to the folder `target`.
    fn link_dir(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J: {}", String::from_utf8_lossy(&out.stderr));
        }
    }

    #[test]
    fn a_folder_behind_a_link_has_no_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        // The folder moved away and a link left where it was: its old name is not Claude Code's.
        let root = repo(&base.join("moved").join("app"));
        fs::create_dir_all(root.join("src")).unwrap();
        link_dir(&base.join("dev"), &base.join("moved"));
        assert_eq!(checkout(&root), s(&root));
        assert_eq!(checkout(&base.join("dev").join("app")), None);
        assert_eq!(checkout(&base.join("dev").join("app").join("src")), None);
    }

    #[test]
    fn what_is_not_read_here_has_no_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real(&tmp);
        let root = repo(&base.join("app"));
        assert_eq!(checkout_of(r"\\server\share\repo"), None);
        assert_eq!(checkout_of("//server/share/repo"), None);
        assert_eq!(checkout_of("relative/repo"), None);
        assert_eq!(checkout_of(&text(&base.join("gone"))), None);
        let dotted = format!("{}/src/..", text(&root));
        fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(checkout_of(&dotted), None, "a `..` in it");
        // A `.git` file the root probe's look refuses: a share, a config that includes a file.
        let share = base.join("share");
        fs::create_dir_all(&share).unwrap();
        fs::write(share.join(".git"), "gitdir: //server/share/x\n").unwrap();
        assert_eq!(checkout(&share), None);
        let wt = worktree(&root.join(".git"), &base.join("wt"), None);
        assert_eq!(checkout(&wt), s(&root));
        fs::write(root.join(".git").join("config"), "[include]\n\tpath = elsewhere\n").unwrap();
        assert_eq!(checkout(&wt), None);
    }
}
