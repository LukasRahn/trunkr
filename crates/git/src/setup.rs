//! What a new worktree lacks: git gives it the files it tracks, and none of those it ignores. Here the
//! ones a project may need there are found, and copied from its main checkout.
//!
//! A file is copied only where git ignores it in the new worktree too: one that would show up as new
//! there (a branch without that rule) may be a secret, and an agent commits what is new. Nothing goes
//! through a link, and nothing that is there already is written over.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use trunkr_core::projects::setup::{inner_path, proposed_run};

use crate::removal::MADE_AGAIN;
use crate::run::{Call, SCAN, Watch};
use crate::service::{Git, failure, not_run};
use crate::trust::UNTRUSTED_ACTION_MESSAGE;

/// How many files are offered.
const OFFERED: usize = 60;
/// How much one worktree gets. It is for settings and keys, and no way to move a database.
const MOST_FILES: usize = 5000;
const MOST_BYTES: u64 = 512 * 1024 * 1024;
/// How deep a folder is gone into.
const DEEPEST: usize = 32;

/// Folders beside [`MADE_AGAIN`] that no worktree misses: made again, or of one editor or test run.
const NOISE: [&str; 40] = [
    ".idea",
    ".vs",
    ".vscode",
    ".history",
    ".fleet",
    ".turbo",
    ".parcel-cache",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".nox",
    ".eggs",
    ".terraform",
    ".svelte-kit",
    ".nuxt",
    ".output",
    ".angular",
    ".expo",
    ".dart_tool",
    ".build",
    ".yarn",
    ".pnpm-store",
    ".nyc_output",
    ".sass-cache",
    ".serverless",
    ".wrangler",
    "pods",
    "deriveddata",
    "bower_components",
    "test-results",
    "playwright-report",
    "htmlcov",
    "logs",
    "log",
    "tmp",
    "temp",
    "obj",
    "worktrees",
    ".worktrees",
];
const NOISE_FILES: [&str; 6] =
    [".ds_store", "thumbs.db", "desktop.ini", ".eslintcache", ".coverage", ".stylelintcache"];
const NOISE_ENDS: [&str; 14] = [
    ".log",
    ".tmp",
    ".swp",
    ".swo",
    ".pyc",
    ".pyo",
    ".class",
    ".o",
    ".pid",
    ".tsbuildinfo",
    ".bak",
    "~",
    ".lcov",
    ".egg-info",
];

/// Names of files with settings or keys of this device.
const SETTINGS: [&str; 26] = [
    "local.properties",
    ".dev.vars",
    ".npmrc",
    ".secrets",
    "docker-compose.override.yml",
    "docker-compose.override.yaml",
    "compose.override.yml",
    "compose.override.yaml",
    "secrets.json",
    "secrets.yml",
    "secrets.yaml",
    "secrets.toml",
    "credentials.json",
    "service-account.json",
    "appsettings.development.json",
    "local.settings.json",
    "local_settings.py",
    "local.json",
    "local.yml",
    "local.yaml",
    "google-services.json",
    "googleservice-info.plist",
    "key.properties",
    "certs",
    "certificates",
    "secrets",
];
const SETTINGS_ENDS: [&str; 9] =
    [".local", ".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".tfvars", ".secret"];

/// A file git ignores, or a folder with nothing else in it, whose path ends in `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub path: String,
    /// By its name it holds settings or a key: a worktree does not run without it.
    pub likely: bool,
}

/// What a project's new worktrees may need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// The likely ones first.
    pub files: Vec<Offer>,
    /// A command that installs what the project is built with.
    pub run: Option<&'static str>,
}

impl Offers {
    /// Whether there is a reason to ask the user about them.
    pub fn say_something(&self) -> bool {
        self.run.is_some() || self.files.iter().any(|file| file.likely)
    }
}

/// Why a file was not copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The main checkout has none any more.
    Gone,
    /// Git does not ignore it in the new worktree.
    NotIgnored,
    /// It is a link, or behind one.
    Link,
    TooMuch,
    Failed,
}

impl Why {
    pub fn line(self) -> &'static str {
        match self {
            Why::Gone => "not there",
            Why::NotIgnored => "not ignored on this branch",
            Why::Link => "a link",
            Why::TooMuch => "too large",
            Why::Failed => "not readable or writable",
        }
    }
}

/// What a new worktree got.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub files: usize,
    /// The ones it did not get, by their path in the setup.
    pub left: Vec<(String, Why)>,
}

impl Copied {
    /// `Not copied: .env.local (not there)`; `None`: everything was.
    pub fn problem(&self) -> Option<String> {
        let (name, why) = self.left.first()?;
        let more = match self.left.len() - 1 {
            0 => String::new(),
            n => format!(", {n} more"),
        };
        let name = trunkr_core::sftp::visible_name(name);
        Some(format!("Not copied: {name} ({}){more}", why.line()))
    }
}

fn is_noise(path: &str) -> bool {
    let path = path.trim_end_matches('/').to_ascii_lowercase();
    let last = path.rsplit('/').next().unwrap_or_default();
    path.split('/').any(|part| MADE_AGAIN.contains(&part) || NOISE.contains(&part))
        || NOISE_FILES.contains(&last)
        || NOISE_ENDS.iter().any(|end| last.ends_with(end))
}

fn is_likely(path: &str) -> bool {
    let path = path.trim_end_matches('/').to_ascii_lowercase();
    let last = path.rsplit('/').next().unwrap_or_default();
    last.starts_with(".env")
        || last.contains(".local.")
        || SETTINGS.contains(&last)
        || SETTINGS_ENDS.iter().any(|end| last.ends_with(end))
}

/// The files to offer of all that git `ignored`: the likely ones first, then the ones near the top.
fn offered<'a>(ignored: impl Iterator<Item = &'a str>) -> Vec<Offer> {
    let offer = |path: &str| {
        let fine = inner_path(path).is_some() && !is_noise(path);
        fine.then(|| Offer { path: path.to_owned(), likely: is_likely(path) })
    };
    let mut files: Vec<Offer> = ignored.filter_map(offer).collect();
    let depth = |path: &str| path.trim_end_matches('/').matches('/').count();
    files.sort_by(|a, b| {
        (!a.likely, depth(&a.path), &a.path).cmp(&(!b.likely, depth(&b.path), &b.path))
    });
    files.truncate(OFFERED);
    files
}

fn is_link(file: &fs::Metadata) -> bool {
    file.is_symlink() || !(file.is_file() || file.is_dir())
}

/// `root` and `name` below it, where no folder on the way there is a link. `Ok(None)`: it is not there.
pub(crate) fn below(root: &Path, name: &str) -> Result<Option<(PathBuf, fs::Metadata)>, Why> {
    let mut path = root.to_path_buf();
    let mut found = None;
    for part in name.trim_end_matches('/').split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(file) if is_link(&file) => return Err(Why::Link),
            Ok(file) => found = Some(file),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Why::Failed),
        }
    }
    Ok(found.map(|file| (path, file)))
}

/// One copy: the files it is about, and how much is left of what it may take.
struct Copy<'a> {
    from: &'a Path,
    to: &'a Path,
    watch: &'a Watch,
    /// With the entry of the setup each is part of.
    files: Vec<(usize, String)>,
    bytes: u64,
}

impl Copy<'_> {
    /// Notes the file or folder `name` of entry `of`, a folder with all that is in it.
    fn note(&mut self, of: usize, name: &str, deep: usize) -> Result<(), Why> {
        let (path, file) = below(self.from, name)?.ok_or(Why::Gone)?;
        if file.is_file() {
            self.bytes = self.bytes.saturating_add(file.len());
            if self.files.len() >= MOST_FILES || self.bytes > MOST_BYTES {
                return Err(Why::TooMuch);
            }
            self.files.push((of, name.to_owned()));
            return Ok(());
        }
        if deep >= DEEPEST {
            return Err(Why::TooMuch);
        }
        for entry in fs::read_dir(&path).map_err(|_| Why::Failed)? {
            let entry = entry.map_err(|_| Why::Failed)?;
            let Some(part) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let name = format!("{name}/{part}");
            // What is made again, and a repository of its own, is not wanted within a folder either.
            if part == ".git" || is_noise(&part) || inner_path(&name).is_none() {
                continue;
            }
            match self.note(of, &name, deep + 1) {
                // A link in a folder stays out, and the rest goes along.
                Ok(()) | Err(Why::Link | Why::Gone) => {}
                Err(why) => return Err(why),
            }
        }
        Ok(())
    }

    /// Copies one file. `Ok(false)`: there is one already.
    fn copy(&self, name: &str) -> Result<bool, Why> {
        let (source, file) = below(self.from, name)?.ok_or(Why::Gone)?;
        if below(self.to, name)?.is_some() {
            return Ok(false);
        }
        if let Some((folder, _)) = name.rsplit_once('/') {
            fs::create_dir_all(self.to.join(folder)).map_err(|_| Why::Failed)?;
            below(self.to, folder)?.ok_or(Why::Failed)?;
        }
        let to = self.to.join(name);
        let copied = (|| -> io::Result<()> {
            let mut from = fs::File::open(&source)?;
            let mut new = OpenOptions::new();
            new.write(true).create_new(true);
            // Never readable for others, not even for a moment.
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                new.mode(0o600);
            }
            let mut new = new.open(&to)?;
            io::copy(&mut from, &mut new)?;
            new.set_permissions(file.permissions())
        })();
        match copied {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(_) => {
                // Half of it is worse than none.
                let _ = fs::remove_file(&to);
                Err(Why::Failed)
            }
        }
    }
}

impl Git {
    /// The checkout a setup takes its files from: the main one of `root`'s repository, else `root`.
    fn main_checkout(&self, root: &str) -> Result<String, String> {
        let rows = self.list_worktrees(root, &[])?;
        let main = rows.into_iter().next().filter(|main| !main.entry.bare && !main.gone);
        let Some(main) = main.map(|main| main.entry.path) else { return Ok(root.to_owned()) };
        if !self.adopt_linked(root, &main) {
            return Err(UNTRUSTED_ACTION_MESSAGE.into());
        }
        Ok(main)
    }

    /// What new worktrees of `root`'s repository may need. On a server nothing is looked for.
    pub fn setup_offers(&self, root: &str, watch: &Watch) -> Result<Offers, String> {
        self.gate(root)?;
        if !self.is_here() {
            return Ok(Offers::default());
        }
        let main = self.main_checkout(root)?;
        let args = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];
        let call = Call { watch: Some(watch), ..Call::new(&args, &main, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git ls-files failed"));
        }
        let main = Path::new(&main);
        // An ignored folder may be a repository of its own, or a worktree.
        let own = |path: &str| path.ends_with('/') && main.join(path).join(".git").exists();
        let ignored = out.stdout.split_terminator('\0').filter(|path| !own(path));
        let is_there =
            |file: &str| fs::symlink_metadata(main.join(file)).is_ok_and(|file| file.is_file());
        Ok(Offers { files: offered(ignored), run: proposed_run(is_there) })
    }

    /// Copies `names` (as [`trunkr_core::projects::Setup`] has them) from the main checkout of `root`'s
    /// repository to its worktree `to`.
    pub fn copy_ignored(
        &self,
        root: &str,
        to: &str,
        names: &[String],
        watch: &Watch,
    ) -> Result<Copied, String> {
        self.gate(root)?;
        if !self.is_here() || names.is_empty() {
            return Ok(Copied::default());
        }
        let from = self.main_checkout(root)?;
        if !self.adopt_linked(root, to) {
            return Err(UNTRUSTED_ACTION_MESSAGE.into());
        }
        let (from, at) = (Path::new(&from), Path::new(to));
        let mut copy = Copy { from, to: at, watch, files: Vec::new(), bytes: 0 };
        let mut said: Vec<Option<Why>> = Vec::new();
        for (of, name) in names.iter().enumerate() {
            let noted = match inner_path(name) {
                Some(name) => copy.note(of, &name, 0),
                None => Err(Why::Failed),
            };
            said.push(noted.err());
        }
        // One entry that is not all there is left out whole.
        copy.files.retain(|(of, _)| said[*of].is_none());
        // Tracked on the new branch: git gave it already.
        copy.files.retain(|(_, name)| !matches!(below(at, name), Ok(Some(_))));
        let ignored = self.which_ignored(to, &copy.files)?;
        let mut copied = 0;
        for ((of, name), ignored) in copy.files.iter().zip(ignored) {
            if copy.watch.cancelled() {
                break;
            }
            let done = if ignored { copy.copy(name) } else { Err(Why::NotIgnored) };
            match done {
                Ok(new) => copied += usize::from(new),
                Err(why) => {
                    said[*of].get_or_insert(why);
                }
            }
        }
        let left = names.iter().zip(said).filter_map(|(name, why)| Some((name.clone(), why?)));
        Ok(Copied { files: copied, left: left.collect() })
    }

    /// Which of `files` git ignores in the worktree `to`.
    fn which_ignored(&self, to: &str, files: &[(usize, String)]) -> Result<Vec<bool>, String> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let names: String = files.iter().map(|(_, name)| format!("{name}\0")).collect();
        let args = ["check-ignore", "-z", "--stdin"];
        let call = Call { stdin: Some(names.as_bytes()), ..Call::new(&args, to, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        // 1: none of them.
        if !matches!(out.code, 0 | 1) {
            return Err(failure(&out.stderr, "git check-ignore failed"));
        }
        let ignored: std::collections::HashSet<&str> = out.stdout.split_terminator('\0').collect();
        Ok(files.iter().map(|(_, name)| ignored.contains(name.as_str())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_keys_are_offered_first_and_what_is_made_again_never() {
        let ignored = [
            "node_modules/",
            "apps/web/.env.local",
            ".env",
            "notes.txt",
            "dist/",
            "debug.log",
            ".DS_Store",
            "apps/web/node_modules/",
            ".claude/settings.local.json",
            "certs/",
            ".vscode/",
            "data/shop.sqlite3",
            "config/dev.pem",
            "../x",
        ];
        let files = offered(ignored.into_iter());
        let names = |likely: bool| {
            let files = files.iter().filter(|file| file.likely == likely);
            files.map(|file| file.path.as_str()).collect::<Vec<_>>()
        };
        let likely = [
            ".env",
            "certs/",
            ".claude/settings.local.json",
            "config/dev.pem",
            "apps/web/.env.local",
        ];
        assert_eq!(names(true), likely);
        assert_eq!(names(false), ["notes.txt", "data/shop.sqlite3"]);
        assert!(files[0].likely && !files[files.len() - 1].likely);
    }

    #[test]
    fn a_worktree_that_did_not_get_all_says_so_in_a_line() {
        let left = |names: &[&str]| Copied {
            files: 1,
            left: names.iter().map(|name| (name.to_string(), Why::Gone)).collect(),
        };
        assert_eq!(left(&[]).problem(), None);
        assert_eq!(
            left(&[".env", "certs/", "x"]).problem().as_deref(),
            Some("Not copied: .env (not there), 2 more")
        );
    }
}
