//! What stands where a step to another commit puts a file.
//!
//! To git an ignored file is one nobody misses: a switch, a merge, a rebase, a revert and the way back
//! of each write over it without a word, and the way back takes away what came in its place. So a step
//! is refused while one is in its way, as git itself refuses it for a file that is not ignored.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind::NotFound;
use std::path::Path;

use trunkr_core::sftp::visible_name;

use crate::changes::nul_ended;
use crate::discard::is_plain_path;
use crate::folder_links::is_junction;
use crate::run::{Call, LOCAL, Opts, SCAN};
use crate::service::{Git, RepoAt, failure, not_run};

/// The files that are not the same on two sides, each with its modes and ids in front.
const DIFF: [&str; 5] = ["diff", "--raw", "--no-abbrev", "--no-renames", "-z"];
/// Two commits may be far apart.
pub(crate) const FAR: Opts = Opts { max_out: LOCAL.max_out, ..SCAN };
/// The files at some paths, or below them, that git does not know, ignored ones too.
const UNKNOWN: [&str; 6] =
    ["ls-files", "--others", "--directory", "--no-empty-directory", "-z", "--"];
/// So many letters of names go to one call: Windows takes no more than 32,767 of all of it.
const CALL_NAMES: usize = 16_000;

/// A file that is not the same on two sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Differs {
    pub path: String,
    /// The other side has it, and this one does not. Not a repository of its own: git leaves the
    /// folder of one as it is.
    pub new: bool,
    /// This side has it, and the other one does not.
    gone: bool,
}

impl Git {
    /// Refuses a step that would change files in another folder, through a link, or put one where
    /// something stands that git does not know. It changes the files that are in each difference
    /// `between` names, as `git diff` reads them; the last of these begins at what is checked out.
    /// Commits git cannot compare are for the step itself to say.
    pub(crate) fn may_step(&self, at: &RepoAt, between: &[&str]) -> Result<(), String> {
        let Some(changes) = self.differs_in_all(at, between)? else { return Ok(()) };
        self.past_no_link(at, &changes)?;
        self.has_room(at, &self.new_files(&changes))
    }

    /// The same for what a rebase onto `onto` makes again on its way: a file that a commit of the
    /// branch wrote and a later one took away.
    pub(crate) fn may_replay(&self, at: &RepoAt, onto: &str) -> Result<(), String> {
        let own = format!("{onto}..HEAD");
        let args = ["log", "--no-show-signature", "--format=", &own, "--"];
        let args = [&args[..1], &DIFF[1..], &args[1..]].concat();
        let out = self.run(&Call::new(&args, &at.root, &FAR)).map_err(not_run)?;
        if out.code != 0 {
            return Ok(());
        }
        let all = differing(&out.stdout);
        let gone: HashSet<&str> =
            all.iter().filter(|it| it.gone).map(|it| it.path.as_str()).collect();
        let written = all.iter().filter(|it| !it.gone && gone.contains(it.path.as_str()));
        let again: HashSet<&str> = written.map(|it| it.path.as_str()).collect();
        self.has_room(at, &again.into_iter().collect::<Vec<_>>())
    }

    fn has_room(&self, at: &RepoAt, paths: &[&str]) -> Result<(), String> {
        in_the_way(&self.unknown_at(at, paths)?).map_or(Ok(()), Err)
    }

    /// The files the other side of `changes` has and this one does not. On a server not those below a
    /// link or a repository of its own that goes for their folder: git knows what stands there, and
    /// [`Self::ignored_of`] gets no answer about them.
    pub(crate) fn new_files<'a>(&self, changes: &'a [Differs]) -> Vec<&'a str> {
        let gone: HashSet<&str> = match self.is_here() {
            true => HashSet::new(),
            false => changes.iter().filter(|it| it.gone).map(|it| it.path.as_str()).collect(),
        };
        let below =
            |path: &str| path.match_indices('/').any(|(end, _)| gone.contains(&path[..end]));
        let new = changes.iter().filter(|it| it.new).map(|it| it.path.as_str());
        new.filter(|path| !below(path)).collect()
    }

    /// The files that differ `between` two commits. `None`: git cannot compare them.
    pub(crate) fn differs(
        &self,
        at: &RepoAt,
        between: &str,
    ) -> Result<Option<Vec<Differs>>, String> {
        let args = [&DIFF[..], &[between, "--"]].concat();
        let out = self.run(&Call::new(&args, &at.root, &FAR)).map_err(not_run)?;
        Ok((out.code == 0).then(|| differing(&out.stdout)))
    }

    /// Those that are in each of `between`, as the last one has them.
    pub(crate) fn differs_in_all(
        &self,
        at: &RepoAt,
        between: &[&str],
    ) -> Result<Option<Vec<Differs>>, String> {
        let mut all: Option<Vec<Differs>> = None;
        for between in between {
            let Some(mut here) = self.differs(at, between)? else { return Ok(None) };
            if let Some(before) = &all {
                let before: HashSet<&str> = before.iter().map(|it| it.path.as_str()).collect();
                here.retain(|it| before.contains(it.path.as_str()));
            }
            all = Some(here);
        }
        Ok(all)
    }

    /// What git does not know and has to go for files at `paths`: what stands there, a folder by its
    /// own name where git knows nothing in it, and a file in place of a folder on the way. On a server
    /// git itself says what it ignores at these paths, and refuses the rest by itself; a file in place
    /// of a folder is not seen there.
    pub(crate) fn unknown_at(&self, at: &RepoAt, paths: &[&str]) -> Result<Vec<String>, String> {
        let there = match self.is_here() {
            _ if paths.is_empty() => return Ok(Vec::new()),
            true => standing(Path::new(&at.root), paths),
            false => self.ignored_of(at, paths)?,
        };
        // Two spellings are one file on these, and git's list has the one on the disk.
        let folds = self.is_here() && cfg!(any(windows, target_os = "macos"));
        let as_named = if folds { ":(literal,icase)" } else { ":(literal)" };
        let (mut found, mut rest) = (Vec::new(), &there[..]);
        while !rest.is_empty() {
            let mut long = 0;
            let fits = rest.iter().take_while(|path| {
                long += as_named.len() + path.len() + 3;
                long < CALL_NAMES
            });
            let (some, more) = rest.split_at(fits.count().max(1));
            rest = more;
            let named: Vec<String> = some.iter().map(|path| format!("{as_named}{path}")).collect();
            let args: Vec<&str> =
                UNKNOWN.into_iter().chain(named.iter().map(String::as_str)).collect();
            let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
            if out.code != 0 {
                return Err(failure(&out.stderr, "git ls-files failed"));
            }
            let names = out.stdout.split_terminator('\0');
            found.extend(names.map(|name| name.trim_end_matches('/').to_owned()));
        }
        Ok(found)
    }

    /// Those of `paths` that git ignores, whether anything is there or not.
    fn ignored_of(&self, at: &RepoAt, paths: &[&str]) -> Result<Vec<String>, String> {
        // None of them is a pattern: one may begin with a `:`.
        let named: Vec<String> = paths.iter().map(|path| format!("./{path}")).collect();
        let list = nul_ended(&named.iter().map(String::as_str).collect::<Vec<_>>());
        // With its index git compares each of them with every file it knows, which takes minutes where
        // there are many. What it knows goes out in the next step.
        let args = ["check-ignore", "--no-index", "-z", "--stdin"];
        let call = Call { stdin: Some(&list), ..Call::new(&args, &at.root, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        match out.code {
            // 1: none of them.
            0 | 1 => {
                let names = out.stdout.split_terminator('\0');
                Ok(names.map(|name| name.strip_prefix("./").unwrap_or(name).to_owned()).collect())
            }
            _ => Err(failure(&out.stderr, "git check-ignore failed")),
        }
    }
}

/// Why a step does not go: these files stand where it has to write. `None` for none.
pub(crate) fn in_the_way(files: &[String]) -> Option<String> {
    let first = visible_name(files.first()?);
    Some(match files.len() - 1 {
        0 => format!("{first} is in the way"),
        more => format!("{first} and {more} more are in the way"),
    })
}

/// From `--raw -z`: `:100644 100644 <id> <id> M` and the path, each ended by a NUL. Between two
/// commits a log has a NUL or a line break more.
fn differing(stdout: &str) -> Vec<Differs> {
    let mut fields = stdout.split('\0').map(|field| field.trim_start_matches('\n'));
    let mut found = Vec::new();
    while let Some(field) = fields.next() {
        let Some(about) = field.strip_prefix(':') else { continue };
        // An answer cut short ends in half a record.
        let Some(path) = fields.next().filter(|path| !path.is_empty()) else { break };
        let about: Vec<&str> = about.split(' ').collect();
        let (mode, status) = (about.get(1).copied(), about.last().copied().unwrap_or_default());
        let (new, gone) = (status == "A" && mode != Some("160000"), status == "D");
        found.push(Differs { path: path.to_owned(), new, gone });
    }
    found
}

/// What is on the way to a file.
#[derive(Clone, Copy)]
enum Way {
    Folder,
    Nothing,
    /// A file or a link, or something that cannot be looked at.
    Else,
}

/// What stands where each of `paths` below `root` needs room: the file or link there, or the folder, or
/// whichever of them is in place of a folder on the way. A junction on the way is a folder, as it is to
/// git, but only where it leads to one. Each folder is looked at once, however many files go there.
pub(crate) fn standing(root: &Path, paths: &[&str]) -> Vec<String> {
    let look = |folder: &str| {
        let at = root.join(folder);
        let leads_on = || is_junction(&at) && fs::metadata(&at).is_ok_and(|it| it.is_dir());
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() || leads_on() => Way::Folder,
            Err(e) if e.kind() == NotFound => Way::Nothing,
            _ => Way::Else,
        }
    };
    let mut way: HashMap<&str, Way> = HashMap::new();
    let (mut seen, mut found) = (HashSet::new(), Vec::new());
    for path in paths.iter().copied().filter(|path| is_plain_path(path)) {
        let mut folders = path.match_indices('/').map(|(end, _)| &path[..end]);
        let stops =
            folders.find_map(|folder| match *way.entry(folder).or_insert_with(|| look(folder)) {
                Way::Folder => None,
                other => Some((folder, other)),
            });
        let at = match stops {
            Some((folder, Way::Else)) => folder,
            Some(_) => continue,
            None => path,
        };
        let gone = || fs::symlink_metadata(root.join(path)).is_err_and(|e| e.kind() == NotFound);
        if (stops.is_some() || !gone()) && seen.insert(at) {
            found.push(at.to_owned());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_and_a_diff_say_which_files_are_new() {
        let id = "0".repeat(40);
        let one = |modes: &str, status: &str, path: &str| {
            format!(":{modes} {id} {id} {status}\0{path}\0")
        };
        let raw = [
            one("000000 100644", "A", "new.rs"),
            one("000000 160000", "A", "lib"),
            "\n".into(),
            one("100644 000000", "D", "old.rs"),
            "\0".into(),
            one("100644 100755", "M", ":odd"),
            format!(":000000 100644 {id}"),
        ]
        .concat();
        let found = differing(&raw);
        let read: Vec<_> = found.iter().map(|it| (it.path.as_str(), it.new, it.gone)).collect();
        let want = [
            ("new.rs", true, false),
            ("lib", false, false),
            ("old.rs", false, true),
            (":odd", false, false),
        ];
        assert_eq!(read, want);
    }

    #[test]
    fn only_what_is_there_stands_in_the_way() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::write(root.join("src/a.rs"), "a").unwrap();
        fs::write(root.join("conf"), "c").unwrap();
        let of = |paths: &[&str]| standing(root, paths);
        assert_eq!(of(&["src/b.rs", "none/a.rs", "none/deep/b.rs", ".git/x"]), [""; 0]);
        assert_eq!(
            of(&["src/a.rs", "conf/a", "conf/b", "src/deep"]),
            ["src/a.rs", "conf", "src/deep"]
        );
    }
}
