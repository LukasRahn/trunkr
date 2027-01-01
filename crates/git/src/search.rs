//! A folder's files as git knows them, what it leaves alone left out, and a text looked for in them.
//! Both run in the checkout's root, which is what the user vouched for, and look at the folder alone.

use std::collections::HashSet;
use std::time::Duration;

use trunkr_core::text_find::{Found, Line, MOST_IN_FILE, Needle};

use crate::run::{Call, Opts, Output, SCAN, Watch};
use crate::service::{Git, RepoAt, failure, not_run};

/// The names of a very large repository, and time for a look at all that is new in it.
const NAMES: Opts = Opts { max_out: 48 << 20, ..SCAN };
/// How many of them are kept.
const MOST_NAMES: usize = 200_000;
/// Every file of it is opened. On a server others wait for their turn meanwhile.
const TEXT: Opts = Opts { timeout: Duration::from_secs(40), max_out: 24 << 20, ..SCAN };

/// Why a folder's files are not git's to say.
pub const IGNORED: &str = "git ignores this folder";

/// What git calls a link, and a repository in this one, in its list.
const NO_FILES: [&str; 2] = ["120000", "160000"];
/// The letter of one that is not on the disk.
const GONE: &str = "R";

/// The files of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesOf {
    /// From the folder, `/` between the parts.
    pub paths: Vec<String>,
    /// There are more.
    pub cut: bool,
}

impl Git {
    /// Where `folder` lies in the checkout `at`: `""` for its root, else `src/seats/`.
    fn below(&self, at: &RepoAt, folder: &str, watch: &Watch) -> Result<String, String> {
        self.gate(&at.root)?;
        let call = ["rev-parse", "--show-prefix"];
        let out = self.run(&Call { watch: Some(watch), ..Call::new(&call, folder, &SCAN) });
        let out = done(out.map_err(not_run)?, &[0])?;
        Ok(out.stdout.strip_suffix('\n').unwrap_or(&out.stdout).to_owned())
    }

    /// [`Self::below`], unless git ignores the whole folder: nothing of what is in it is in its lists
    /// then, though somebody looks at this very folder.
    fn below_and_known(&self, at: &RepoAt, folder: &str, watch: &Watch) -> Result<String, String> {
        let below = self.below(at, folder, watch)?;
        if !below.is_empty() {
            // What git keeps of it all the same is not all that is in it.
            let folder = format!("./{below}");
            let call = ["check-ignore", "-q", "--no-index", "--", &folder];
            let out = self.run(&Call { watch: Some(watch), ..Call::new(&call, &at.root, &SCAN) });
            // 1: it does not.
            if done(out.map_err(not_run)?, &[0, 1])?.code == 0 {
                return Err(IGNORED.into());
            }
        }
        Ok(below)
    }

    /// The files of `folder` in the checkout `at`: what git keeps and what is new and not ignored, as
    /// far as it is on the disk. No link is one. `Err` too for a folder that git ignores.
    pub fn files(&self, at: &RepoAt, folder: &str, watch: &Watch) -> Result<FilesOf, String> {
        let below = self.below_and_known(at, folder, watch)?;
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "-t", "--stage", "--deleted"];
        args.extend(["--others", "--exclude-standard", "--"]);
        args.extend((!below.is_empty()).then_some(below.as_str()));
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &NAMES) };
        let out = done(self.run(&call).map_err(not_run)?, &[0])?;
        // Each with a letter before it; what git keeps with its mode, its id and its side too.
        let rows = || {
            whole(&out).filter_map(|row| match row.split_once(' ')? {
                ("?", path) => Some(("?", "", path)),
                (is, rest) => {
                    let (about, path) = rest.split_once('\t')?;
                    Some((is, about.split(' ').next()?, path))
                }
            })
        };
        let gone: HashSet<&str> =
            rows().filter(|(is, ..)| *is == GONE).map(|(.., path)| path).collect();
        let mut of = FilesOf { paths: Vec::new(), cut: out.cut };
        let mut had = HashSet::new();
        for (_, mode, path) in rows() {
            let Some(name) = path.strip_prefix(&below) else { continue };
            // A folder is a repository in this one, and a name that is no text opens nothing.
            let no_file = NO_FILES.contains(&mode) || name.is_empty() || name.ends_with('/');
            // One in conflict stands there once for each side.
            if no_file || name.contains('\u{fffd}') || gone.contains(path) || !had.insert(name) {
                continue;
            }
            if of.paths.len() == MOST_NAMES {
                of.cut = true;
                break;
            }
            of.paths.push(name.to_owned());
        }
        Ok(of)
    }

    /// The lines of the files of `folder` ([`Self::files`]) that have `needle`, as it is written:
    /// nothing in it is a pattern.
    pub fn search(
        &self,
        at: &RepoAt,
        folder: &str,
        needle: &Needle,
        watch: &Watch,
    ) -> Result<Found, String> {
        let below = self.below_and_known(at, folder, watch)?;
        let most = format!("--max-count={MOST_IN_FILE}");
        let run = |most: Option<&str>| {
            let mut args = vec!["--literal-pathspecs", "grep"];
            args.extend(["--untracked", "--no-recurse-submodules", "--no-textconv", "--no-color"]);
            args.extend(["--no-column", "--full-name", "-H", "-n", "-z", "-I", "-F"]);
            args.extend((!needle.case).then_some("-i"));
            args.extend(most);
            args.extend(["-e", &needle.text, "--"]);
            args.extend((!below.is_empty()).then_some(below.as_str()));
            self.run(&Call { watch: Some(watch), ..Call::new(&args, &at.root, &TEXT) })
        };
        let mut out = run(Some(&most)).map_err(not_run)?;
        // Before 2.38 it knows no such option, and says how it is used.
        if out.code == 129 {
            out = run(None).map_err(not_run)?;
        }
        // 1: nothing has it.
        Ok(read(&done(out, &[0, 1])?, &below, needle))
    }
}

/// `out`, if git ended with one of `codes`.
fn done(out: Output, codes: &[i32]) -> Result<Output, String> {
    if codes.contains(&out.code) {
        Ok(out)
    } else {
        Err(failure(&out.stderr, "git could not search"))
    }
}

/// The rows of a list that ends each with a NUL; the last of one that was cut may be half a name.
fn whole(out: &Output) -> impl Iterator<Item = &str> {
    let end = out.stdout.rfind('\0').unwrap_or(0);
    out.stdout[..end].split('\0').filter(|row| !row.is_empty())
}

/// `path`, NUL, the line's number, NUL, the line.
fn read(out: &Output, below: &str, needle: &Needle) -> Found {
    let mut found = Found { cut: out.cut, ..Found::default() };
    let (mut lines, mut last, mut in_file) = (0, "", 0);
    let text = out.stdout.as_str();
    let text = if out.cut { &text[..text.rfind('\n').unwrap_or(0)] } else { text };
    for row in text.split('\n') {
        let mut parts = row.splitn(3, '\0');
        let (Some(path), Some(number), Some(line)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Some(path), Ok(number)) = (path.strip_prefix(below), number.parse()) else { continue };
        in_file = if path == last { in_file + 1 } else { 1 };
        last = path;
        // From a git that was not told how many are enough.
        if in_file > MOST_IN_FILE {
            continue;
        }
        if !found.take(path, Line::new(number, line, needle), &mut lines) {
            break;
        }
    }
    found
}
