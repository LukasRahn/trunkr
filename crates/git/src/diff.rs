//! One file's diff: what it is asked with, what its answer is before it becomes rows
//! ([`trunkr_core::diff_lines`]), and one hunk of it staged or taken back.

use std::fs;
use std::path::Path;

use trunkr_core::diff_lines::{DiffKind, DiffLine, added_lines, diff_lines};
use trunkr_core::home::same_path;

use crate::run::{Call, FILE, LOCAL, Opts, Output, WRITE, Watch};
use crate::service::{Disk, Git, RepoAt, failure, not_run};

/// In front of every diff. `--no-optional-locks`: no `index.lock`, which would race an agent's own
/// git in the worktree. The others keep a repository's config from starting a program, from
/// rewriting what is shown, or (`color.ui=always`) from hiding each `@@` behind an escape code.
/// The last two: a repository inside this one has a config of its own, so git must not look into
/// it, and a moved one shows as the one line it is.
pub const DIFF_ARGS: [&str; 7] = [
    "--no-optional-locks",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--ignore-submodules=dirty",
    "--submodule=short",
];

/// A worktree's own git folder and the repository's. Absolute, or a main checkout would say
/// `.git`. Two lines or nothing: a git before 2.31 echoes the option it does not know.
pub const GIT_DIRS_ARGS: [&str; 4] =
    ["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"];

/// Whether `git_dir` is `<common>/worktrees/<name>`, where git itself keeps a linked worktree's
/// files. A `.git` file can name any folder, and with `extensions.worktreeConfig` on, a
/// `config.worktree` there is read, however right its `commondir` is. Compared as the system
/// compares names: this decides about trust, so a folder that differs only in case is another one
/// where it can be. `windows`: the folders are a Windows system's.
pub fn is_linked_git_dir(git_dir: &str, common: &str, windows: bool) -> bool {
    let parent = git_dir.trim_end_matches('/').rsplit_once('/').map(|(parent, _)| parent);
    let worktrees = format!("{}/worktrees", common.trim_end_matches('/'));
    parent.is_some_and(|parent| same_path(parent, &worktrees, windows))
}

/// Above this a diff is not shown ([`FILE`] keeps no more).
pub const MAX_DIFF_BYTES: usize = FILE.max_out;
/// All of a file with what changed in it: the lines it has and those it had.
const FULL: Opts = Opts { max_out: 4 * FILE.max_out, ..FILE };

/// Behind [`DIFF_ARGS`] for a diff that is read here: the user's own settings change neither what
/// the parser reads nor what [`Git::stage_hunks`] hands back to git. The whole ids say later whether
/// the file is still the one that was shown.
const PATCH_ARGS: [&str; 6] =
    ["--full-index", "-U3", "--inter-hunk-context=0", "--src-prefix=a/", "--dst-prefix=b/", "-M"];

/// Which two versions of a file a diff compares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    /// A file git does not track: all of it is added.
    New,
    /// The file as it is with what is staged.
    Unstaged,
    /// What is staged with the last commit.
    Staged,
    /// A commit with `parent`, or with nothing when it has none.
    Commit { id: String, parent: Option<String> },
    /// The file as it is with this commit, whatever of it is staged or committed since.
    Since(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub rows: Vec<DiffLine>,
    /// git's own text, where one of its hunks can be staged or taken back. Which one is counted as
    /// the hunk headers in `rows`.
    pub patch: Option<String>,
    /// Said in place of rows.
    pub note: Option<&'static str>,
}

pub(crate) const TOO_LARGE: &str = "Too large to show";
const UNREADABLE: &str = "Could not read this file";
pub const BINARY: &str = "Binary file";
/// Said by a commit's name that is none.
const NO_COMMIT: &str = "This is not a commit";
const EMPTY: &str = "Empty file";
const FILE_MOVED: &str = "The file changed. Look again";

/// Whether `text` is a full commit id, as git prints it (SHA-1 or SHA-256). Anything else in front
/// of `--` could be read as an option or a ref.
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// git's own line for a file it will not diff. At column 0: every line of a real diff has a marker.
pub fn is_binary_diff(diff: &str) -> bool {
    diff.lines().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"))
}

/// A file git does not track yet as all-added rows; `Err` says in a few words why there are none.
pub fn untracked_lines(root: &str, file: &str) -> Result<Vec<DiffLine>, &'static str> {
    let real_root = fs::canonicalize(root).map_err(|_| UNREADABLE)?;
    Ok(added_lines(&new_file(&real_root, Path::new(root), file)?))
}

/// What a file git does not track yet holds. Only a plain file: a link in an agent's worktree may
/// point anywhere, and this would show what it points at. `real_root` is `root` with its links
/// followed.
pub(crate) fn new_file(real_root: &Path, root: &Path, file: &str) -> Result<String, &'static str> {
    let bytes = plain_file(real_root, root, file, MAX_DIFF_BYTES)?;
    if bytes.contains(&0) {
        return Err(BINARY);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The plain file `file` of the checkout, no longer than `most`.
pub(crate) fn plain_file(
    real_root: &Path,
    root: &Path,
    file: &str,
    most: usize,
) -> Result<Vec<u8>, &'static str> {
    let path = root.join(file);
    let meta = fs::symlink_metadata(&path).map_err(|_| UNREADABLE)?;
    // The real path too: a folder on the way may have become a link since the list was read.
    let inside = fs::canonicalize(&path).map_err(|_| UNREADABLE)?;
    if !meta.is_file() || !inside.starts_with(real_root) {
        return Err("Not a plain file");
    }
    if meta.len() > most as u64 {
        return Err(TOO_LARGE);
    }
    fs::read(&path).map_err(|_| UNREADABLE)
}

impl Git {
    /// The diff of one file, and of a renamed one with its old path `from`. A file without rows has a
    /// note instead.
    pub fn file_diff(
        &self,
        at: &RepoAt,
        side: &Side,
        path: &str,
        from: Option<&str>,
        watch: &Watch,
    ) -> Result<FileDiff, String> {
        self.file_diff_and_id(at, side, path, from, watch).map(|(diff, _)| diff)
    }

    /// The diff, and the id of the file's new version where git said it.
    pub(crate) fn file_diff_and_id(
        &self,
        at: &RepoAt,
        side: &Side,
        path: &str,
        from: Option<&str>,
        watch: &Watch,
    ) -> Result<(FileDiff, Option<String>), String> {
        self.gate(&at.root)?;
        if *side == Side::New {
            if at.disk != Disk::Here {
                return self.new_there(at, path, watch).map(|diff| (diff, None));
            }
            let diff = match untracked_lines(&at.root, path) {
                Ok(rows) if rows.is_empty() => noted(EMPTY),
                Ok(rows) => FileDiff { rows, ..FileDiff::default() },
                Err(note) => noted(note),
            };
            return Ok((diff, None));
        }
        // Both names of a rename, or git shows one file gone and another one new.
        let paths: Vec<&str> = [path].into_iter().chain(from).collect();
        let out = self.patch(at, side, &[], &paths, &FILE, watch)?;
        let id = blob_ids(&out.stdout).map(|(_, new)| new.to_owned());
        let mut diff = if out.cut { noted(TOO_LARGE) } else { file_diff(out.stdout) };
        // Of a commit there is nothing to stage.
        let stages = matches!(side, Side::Unstaged | Side::Staged);
        diff.patch = diff.patch.filter(|_| stages);
        Ok((diff, id))
    }

    /// All lines of a file with what `side` changed in it, as one change without a gap. `Err` as well
    /// where that is too much.
    pub fn file_in_full(
        &self,
        at: &RepoAt,
        side: &Side,
        path: &str,
        from: Option<&str>,
        watch: &Watch,
    ) -> Result<Vec<DiffLine>, String> {
        let paths: Vec<&str> = [path].into_iter().chain(from).collect();
        let out = self.patch(at, side, &["-U2000000"], &paths, &FULL, watch)?;
        if out.cut {
            return Err(TOO_LARGE.into());
        }
        Ok(file_diff(out.stdout).rows)
    }

    /// git's own text of what `side` changed in `paths`.
    pub(crate) fn patch(
        &self,
        at: &RepoAt,
        side: &Side,
        more: &[&str],
        paths: &[&str],
        opts: &Opts,
        watch: &Watch,
    ) -> Result<Output, String> {
        self.gate(&at.root)?;
        let between = between(side)?;
        let args = [
            &["-c", "diff.suppressBlankEmpty=false", "--literal-pathspecs"],
            &DIFF_ARGS[..],
            &PATCH_ARGS,
            more,
            &between,
            &["--"],
            paths,
        ]
        .concat();
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, opts) };
        let out = self.run(&call).map_err(not_run)?;
        match out.code {
            0 => Ok(out),
            _ => Err(failure(&out.stderr, "git diff failed")),
        }
    }

    /// The diff of a file git does not track yet on a server, with [`untracked_lines`]' refusals: git
    /// reads it there. It lists only what lies in the checkout itself, never something behind a link.
    fn new_there(&self, at: &RepoAt, path: &str, watch: &Watch) -> Result<FileDiff, String> {
        let list = ["--literal-pathspecs", "ls-files", "-z", "--others", "--", path];
        let call = Call { watch: Some(watch), ..Call::new(&list, &at.root, &LOCAL) };
        let listed = self.run(&call).map_err(not_run)?;
        if listed.stdout.strip_suffix('\0') != Some(path) {
            return Ok(noted(UNREADABLE));
        }
        // A file called `-` would be git's stdin.
        let own = format!("./{path}");
        let args = [&DIFF_ARGS[..], &["--no-index", "--", "/dev/null", &own]].concat();
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &FILE) };
        let out = self.run(&call).map_err(not_run)?;
        // 1: the two differ.
        if out.code != 1 {
            return Ok(noted(UNREADABLE));
        }
        if out.cut {
            return Ok(noted(TOO_LARGE));
        }
        let mode = out.stdout.lines().find_map(|line| line.strip_prefix("new file mode "));
        if mode.is_some_and(|mode| !mode.starts_with("100")) {
            return Ok(noted("Not a plain file"));
        }
        let mut diff = file_diff(out.stdout);
        diff.rows.retain(|row| row.kind == DiffKind::Add);
        diff.patch = None;
        Ok(diff)
    }

    /// Stages `hunks` of an unstaged diff, or takes those of a staged diff back. Nothing happens when
    /// what is staged is not what the diff was read with.
    pub fn stage_hunks(
        &self,
        at: &RepoAt,
        side: &Side,
        path: &str,
        diff: &FileDiff,
        hunks: Hunks,
    ) -> Result<(), String> {
        self.gate(&at.root)?;
        let (patch, back) = (diff.patch.as_deref(), *side == Side::Staged);
        let part = patch.and_then(|patch| Some((patch, part_of(patch, hunks, back)?)));
        let Some((patch, part)) = part else {
            return Err("This cannot be staged in parts".into());
        };
        let apply = ["apply", "--cached", "--whitespace=nowarn", "--no-ignore-whitespace"];
        let (reverse, staged): (&[&str], _) = match side {
            Side::Unstaged => (&["-"], blob_ids(patch).map(|(old, _)| old)),
            Side::Staged => (&["--reverse", "-"], blob_ids(patch).map(|(_, new)| new)),
            Side::New | Side::Commit { .. } | Side::Since(_) => {
                return Err("This cannot be staged in parts".into());
            }
        };
        // git would take the same lines elsewhere in the file for the ones meant.
        let args = ["--literal-pathspecs", "ls-files", "--stage", "-z", "--", path];
        let now = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
        if staged.is_none() || now.stdout.split(' ').nth(1) != staged {
            return Err(FILE_MOVED.into());
        }
        let args = [&apply[..], reverse].concat();
        let call = Call { stdin: Some(part.as_bytes()), ..Call::new(&args, &at.root, &WRITE) };
        let out = self.write(&call).map_err(not_run)?;
        if out.code == 0 {
            return Ok(());
        }
        let moved = ["does not apply", "does not exist in index", "does not match index"];
        if moved.iter().any(|said| out.stderr.contains(said)) {
            return Err(FILE_MOVED.into());
        }
        Err(failure(&out.stderr, "git apply failed"))
    }
}

/// What git is asked to compare for `side`.
pub(crate) fn between(side: &Side) -> Result<Vec<&str>, String> {
    let ids = match side {
        // git has nothing to compare it with.
        Side::New | Side::Unstaged => vec![],
        Side::Staged => return Ok(vec!["--cached"]),
        Side::Commit { id, parent } => {
            vec![parent.as_deref().unwrap_or_else(|| empty_tree(id)), id.as_str()]
        }
        Side::Since(base) => vec![base.as_str()],
    };
    if ids.iter().all(|id| is_object_id(id)) { Ok(ids) } else { Err(NO_COMMIT.into()) }
}

fn noted(note: &'static str) -> FileDiff {
    FileDiff { note: Some(note), ..FileDiff::default() }
}

/// The tree without a file, which git knows in every repository: in the ids' own length.
pub(crate) fn empty_tree(id: &str) -> &'static str {
    match id.len() {
        64 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        _ => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    }
}

/// git's answer as it is shown.
pub(crate) fn file_diff(text: String) -> FileDiff {
    if is_binary_diff(&text) {
        return noted(BINARY);
    }
    let rows = diff_lines(&text);
    let head = || text.lines().take_while(|line| !line.starts_with("@@"));
    let says = |start: &str| head().any(|line| line.starts_with(start));
    if rows.is_empty() {
        return noted(if says("rename from ") {
            "Renamed without a change"
        } else if says("new file mode ") || says("deleted file mode ") {
            EMPTY
        } else if says("old mode ") {
            "Only its mode changed"
        } else {
            "No changes left"
        });
    }
    // A plain change of a plain file. With a new name or a new mode a hunk would take that along, and
    // text that was not UTF-8 would go back as something else.
    let plain = head().skip(1).all(|line| {
        let index = line.starts_with("index ") && line.contains(" 100");
        index || line.starts_with("--- a/") || line.starts_with("+++ b/") || is_quoted(line)
    });
    let one = text.lines().filter(|line| line.starts_with("diff ")).count() == 1;
    let patch = (plain && one && !text.contains('\u{fffd}')).then_some(text);
    FileDiff { rows, patch, note: None }
}

/// The two lines with the names, where git wrote an odd one as a quoted string.
fn is_quoted(line: &str) -> bool {
    line.starts_with("--- \"a/") || line.starts_with("+++ \"b/")
}

/// The ids of both versions, from `index <old>..<new> <mode>`.
pub(crate) fn blob_ids(patch: &str) -> Option<(&str, &str)> {
    let index = patch.lines().find_map(|line| line.strip_prefix("index "))?;
    index.split(' ').next()?.split_once("..")
}

/// Which of a diff's hunks a step is about, counted as the headers in [`FileDiff::rows`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hunks {
    One(usize),
    AllBut(usize),
}

impl Hunks {
    fn holds(self, hunk: usize) -> bool {
        match self {
            Hunks::One(one) => one == hunk,
            Hunks::AllBut(one) => one != hunk,
        }
    }
}

/// `hunks` alone of git's `patch`, fit for `git apply`, or for `git apply --reverse` (`back`). `None`:
/// there are none. git looks for a hunk first where its header has it, so the ones behind a hunk that
/// is left out say where they are without it: the same lines may stand somewhere else in the file.
fn part_of(patch: &str, hunks: Hunks, back: bool) -> Option<String> {
    // Every line of a hunk has a marker in front, so an `@@` there is a header.
    let mut starts: Vec<usize> = patch.match_indices("\n@@").map(|(at, _)| at + 1).collect();
    let mut part = patch[..*starts.first()?].to_owned();
    let head = part.len();
    starts.push(patch.len());
    // By how many lines the ones that are in move what comes behind them.
    let mut moved = 0;
    let bounds = starts.windows(2).enumerate().filter(|(at, _)| hunks.holds(*at));
    for (_, range) in bounds {
        let hunk = &patch[range[0]..range[1]];
        let (header, lines) = hunk.split_once('\n')?;
        let (ranges, inside) = header.strip_prefix("@@ -")?.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let ((old_at, old_n), (new_at, new_n)) = (span(old)?, span(new)?);
        // A range without a line names the one before it.
        let first = |at: i64, n: i64| if n == 0 { at + 1 } else { at };
        let named = |at: i64, n: i64| if n == 0 { at - 1 } else { at };
        let (old_at, new_at) = match back {
            false => (old_at, named(first(old_at, old_n) + moved, new_n)),
            true => (named(first(new_at, new_n) - moved, old_n), new_at),
        };
        moved += new_n - old_n;
        part.push_str(&format!("@@ -{old_at},{old_n} +{new_at},{new_n} @@{inside}\n{lines}"));
    }
    (part.len() > head).then_some(part)
}

/// `a` and `b` of `a,b` in a hunk's header; without a `b` it is one line.
fn span(range: &str) -> Option<(i64, i64)> {
    let (at, n) = range.split_once(',').unwrap_or((range, "1"));
    Some((at.parse().ok()?, n.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: bool = cfg!(windows);

    #[test]
    fn only_a_full_id_is_a_commit() {
        assert!(is_object_id(&"a".repeat(40)));
        assert!(is_object_id(&"f".repeat(64)));
        for no in ["", "HEAD", "--output=x", &"a".repeat(39), &"g".repeat(40)] {
            assert!(!is_object_id(no), "{no}");
        }
    }

    #[test]
    fn a_linked_worktree_keeps_its_git_folder_in_the_repository() {
        assert!(is_linked_git_dir("/r/.git/worktrees/x", "/r/.git", WINDOWS));
        assert!(is_linked_git_dir("/r/.git/worktrees/x/", "/r/.git/", WINDOWS));
        for no in ["/r/.git", "/w/x/G", "/r/.git/worktrees/x/y", "/other/.git/worktrees/x", "x"] {
            assert!(!is_linked_git_dir(no, "/r/.git", WINDOWS), "{no}");
        }
        let shouted = is_linked_git_dir("C:/R/.git/worktrees/x", "c:\\r\\.git", WINDOWS);
        assert_eq!(
            shouted,
            cfg!(windows),
            "case and separators count where the system has them count"
        );
    }

    #[test]
    fn only_git_own_line_says_binary() {
        assert!(is_binary_diff("diff --git a/x b/x\nBinary files a/x and b/x differ\n"));
        assert!(!is_binary_diff("@@ -1 +1 @@\n+Binary files a/x and b/x differ\n"));
    }

    #[test]
    fn a_new_file_reads_as_added_and_only_a_plain_text_file_reads_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("new.txt"), "a\nb\n").unwrap();
        fs::write(root.join("bin.dat"), [b'a', 0, b'b']).unwrap();
        fs::write(root.join("big.txt"), "x\n".repeat(MAX_DIFF_BYTES)).unwrap();
        fs::write(tmp.path().join("outside.txt"), "secret\n").unwrap();
        let read = |file: &str| {
            let rows = untracked_lines(root.to_str().unwrap(), file)?;
            Ok(rows.into_iter().map(|row| row.text).collect::<Vec<_>>())
        };
        assert_eq!(read("sub/new.txt"), Ok(vec!["+a".to_owned(), "+b".to_owned()]));
        assert_eq!(read("bin.dat"), Err("Binary file"));
        assert_eq!(read("big.txt"), Err("Too large to show"));
        assert_eq!(read("sub"), Err("Not a plain file"));
        assert_eq!(read("../outside.txt"), Err("Not a plain file"));
        assert_eq!(read("gone.txt"), Err("Could not read this file"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join("outside.txt"), root.join("link")).unwrap();
            assert_eq!(read("link"), Err("Not a plain file"));
            std::os::unix::fs::symlink(tmp.path(), root.join("dir")).unwrap();
            assert_eq!(read("dir/outside.txt"), Err("Not a plain file"));
        }
    }
    const HEAD: &str = "diff --git a/x b/x\nindex aaa..bbb 100644\n--- a/x\n+++ b/x\n";
    const HUNKS: [&str; 3] = [
        "@@ -1,2 +1,2 @@\n-a\n+@@ b\n c\n",
        "@@ -9 +9 @@ fn x\n-d\n+e\n",
        "@@ -20,0 +21 @@\n+f\n\\ No newline at end of file\n",
    ];

    #[test]
    fn a_part_of_the_hunks_says_where_they_are_without_the_others() {
        let patch = format!("{HEAD}{}", HUNKS.concat());
        let headers = |hunks, back| -> Vec<String> {
            let part = part_of(&patch, hunks, back).unwrap_or_default();
            part.lines().filter(|line| line.starts_with("@@ -")).map(str::to_owned).collect()
        };
        let one = |n| headers(Hunks::One(n), false);
        assert_eq!(one(0), ["@@ -1,2 +1,2 @@"]);
        assert_eq!(one(1), ["@@ -9,1 +9,1 @@ fn x"]);
        assert_eq!(one(2), ["@@ -20,0 +21,1 @@"]);
        assert_eq!(one(3), [""; 0]);
        assert_eq!(part_of(HEAD, Hunks::One(0), false), None);
        let whole = part_of(&patch, Hunks::One(2), false).unwrap();
        assert_eq!(whole, format!("{HEAD}@@ -20,0 +21,1 @@\n+f\n\\ No newline at end of file\n"));
        assert_eq!(blob_ids(&patch), Some(("aaa", "bbb")));
        // Two lines more in the first, one less in the second.
        let patch = concat!(
            "h\n@@ -1,1 +1,3 @@\n a\n+b\n+c\n",
            "@@ -10,2 +12,1 @@\n d\n-e\n@@ -30,1 +31,1 @@\n-f\n+g\n",
        );
        let headers = |hunks, back| -> Vec<String> {
            let part = part_of(patch, hunks, back).unwrap();
            part.lines().filter(|line| line.starts_with("@@ -")).map(str::to_owned).collect()
        };
        let but = |n| headers(Hunks::AllBut(n), false);
        assert_eq!(but(0), ["@@ -10,2 +10,1 @@", "@@ -30,1 +29,1 @@"]);
        assert_eq!(but(1), ["@@ -1,1 +1,3 @@", "@@ -30,1 +32,1 @@"]);
        // Taken back out of the new file, the ones before it stay in.
        assert_eq!(headers(Hunks::One(1), true), ["@@ -12,2 +12,1 @@"]);
        assert_eq!(headers(Hunks::One(2), true), ["@@ -31,1 +31,1 @@"]);
    }

    #[test]
    fn only_a_plain_change_can_be_staged_in_parts() {
        let diff = |head: &str| file_diff(format!("diff --git a/x b/x\n{head}{}", HUNKS[0]));
        let names = "--- a/x\n+++ b/x\n";
        let plain = diff(&format!("index aaa..bbb 100755\n{names}"));
        assert_eq!((plain.rows.len(), plain.note), (4, None));
        assert!(plain.patch.is_some());
        let odd = "index aaa..bbb 100644\n--- \"a/\\tx\"\n+++ \"b/\\tx\"\n";
        assert!(diff(odd).patch.is_some());
        for head in [
            "new file mode 100644\nindex 000..bbb\n--- /dev/null\n+++ b/x\n".to_owned(),
            format!("old mode 100644\nnew mode 100755\nindex aaa..bbb\n{names}"),
            format!("similarity index 90%\nrename from y\nrename to x\nindex a..b 100644\n{names}"),
            format!("index aaa..bbb 160000\n{names}"),
            format!("index aaa..bbb 120000\n{names}"),
        ] {
            let found = diff(&head);
            assert_eq!((found.rows.len(), found.patch), (4, None), "{head}");
        }
        let lossy = file_diff(format!("{HEAD}@@ -1 +1 @@\n-a\n+\u{fffd}\n"));
        assert_eq!((lossy.rows.len(), lossy.patch), (3, None));
    }

    #[test]
    fn a_diff_without_lines_says_why() {
        let note = |head: &str| file_diff(format!("diff --git a/x b/x\n{head}")).note;
        let binary = "index aaa..bbb 100644\nBinary files a/x and b/x differ\n";
        assert_eq!(note(binary), Some("Binary file"));
        let renamed = "similarity index 100%\nrename from y\nrename to x\n";
        assert_eq!(note(renamed), Some("Renamed without a change"));
        assert_eq!(note("old mode 100644\nnew mode 100755\n"), Some("Only its mode changed"));
        assert_eq!(note("new file mode 100644\nindex 000..e69\n"), Some("Empty file"));
        assert_eq!(file_diff(String::new()).note, Some("No changes left"));
    }
}
