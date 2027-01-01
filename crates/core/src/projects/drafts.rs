//! Drafts: the folders "Just start" makes, for an agent or a terminal that is of no project yet. A
//! draft is light. Closed with nothing in its folder, the folder goes; with something in it, it
//! stays and can be gone on with. No file in one is ever deleted: the folder goes by a call that
//! takes only an empty one. Which folders are drafts is kept on this device, in
//! [`Kept::drafts`](super::Kept).

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{
    Config, Project, free_folder, own_git, parent_of_newest, takes_what_is_in, text, usual_folder,
};
use crate::home::{inside, same_path};
use crate::path_links::is_network_path;
use crate::session::Conversation;

/// How many drafts are remembered. One that falls off the end only leaves the list.
const REMEMBERED: usize = 60;
/// How many entries of a draft's folder are looked at for what it has become.
const LOOKED_AT: usize = 400;
/// So many files and folders are more than a try.
const SEVERAL: usize = 3;
/// The folder for drafts where the user has none for projects.
const FIRST_FOLDER: &str = "code";

/// A folder that "Just start" made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub folder: String,
    /// What was worked on in it, once that is known.
    pub topic: Option<String>,
    /// The agent that was in it last, by its id in the catalog, and the account it had (`""`: its
    /// own login).
    pub agent: Option<String>,
    pub account: Option<String>,
    /// The conversation that agent was in.
    pub talk: Option<String>,
    /// "Make it a project" was offered, and the user closed that.
    pub declined: bool,
}

impl Draft {
    /// What a row calls it: by its work, else by its folder.
    pub fn name(&self) -> String {
        self.topic.clone().unwrap_or_else(|| super::folder_name(&self.folder))
    }

    /// The conversation to go on with.
    pub fn conversation(&self) -> Option<Conversation> {
        self.agent.clone().zip(self.talk.clone())
    }

    fn from_json(v: &Value) -> Option<Draft> {
        let field = |key: &str| text(v, key).map(str::to_owned);
        Some(Draft {
            // The disk is asked for each: none that leads off this device.
            folder: field("folder").filter(|folder| !is_network_path(folder))?,
            topic: field("topic"),
            agent: field("agent"),
            // An empty one says something here.
            account: v.get("account").and_then(Value::as_str).map(str::to_owned),
            talk: field("conversation"),
            declined: v["declined"] == true,
        })
    }

    fn to_json(&self) -> Value {
        let mut json = json!({ "folder": self.folder });
        let fields = [
            ("topic", &self.topic),
            ("agent", &self.agent),
            ("account", &self.account),
            ("conversation", &self.talk),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                json[key] = value.as_str().into();
            }
        }
        if self.declined {
            json["declined"] = true.into();
        }
        json
    }
}

/// The drafts of this device, the one used last first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drafts(Vec<Draft>);

impl Drafts {
    pub(super) fn load(kept: Option<&Value>) -> Drafts {
        let list = kept.and_then(|kept| kept.get("drafts")?.as_array()).into_iter().flatten();
        Drafts(list.filter_map(Draft::from_json).take(REMEMBERED).collect())
    }

    pub(super) fn save(&self, json: &mut Value) {
        if !self.0.is_empty() {
            json["drafts"] = self.0.iter().map(Draft::to_json).collect();
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Draft> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The draft on `folder`, or the one that lies in it.
    pub fn of(&self, folder: &str, windows: bool) -> Option<&Draft> {
        self.0.iter().find(|draft| inside(folder, &draft.folder, windows))
    }

    /// `folder` was just made for one, or one is gone on with: it is the first of the list.
    pub fn begin(&mut self, folder: &str, windows: bool) {
        let at = self.0.iter().position(|draft| same_path(&draft.folder, folder, windows));
        let draft = match at {
            Some(at) => self.0.remove(at),
            None => Draft { folder: folder.to_owned(), ..Draft::default() },
        };
        self.0.insert(0, draft);
        self.0.truncate(REMEMBERED);
    }

    /// One that was taken off the list by mistake is back in it.
    pub fn put_back(&mut self, draft: &Draft, windows: bool) {
        self.begin(&draft.folder, windows);
        self.0[0] = draft.clone();
    }

    /// Changes what is kept of the draft on `folder`; whether that is another one now.
    pub fn change(&mut self, folder: &str, windows: bool, change: impl FnOnce(&mut Draft)) -> bool {
        let same = |draft: &&mut Draft| same_path(&draft.folder, folder, windows);
        let Some(draft) = self.0.iter_mut().find(same) else { return false };
        let before = draft.clone();
        change(draft);
        *draft != before
    }

    pub(super) fn move_folders(&mut self, moved: impl Fn(&str) -> String) {
        for draft in &mut self.0 {
            draft.folder = moved(&draft.folder);
        }
    }

    /// Its folder is gone, or the user wants it off the list.
    pub fn forget(&mut self, folder: &str, windows: bool) {
        self.0.retain(|draft| !same_path(&draft.folder, folder, windows));
    }

    /// One that became a project, or a part of one, is no draft any more; nor is one that a project was
    /// made in.
    pub(super) fn prune(&mut self, projects: &[Project], home: &str, windows: bool) {
        let checkouts: Vec<&str> =
            projects.iter().flat_map(|p| &p.checkouts).map(|c| c.folder.as_str()).collect();
        let of = |draft: &Draft, at: &str| {
            takes_what_is_in(at, home, windows) && inside(&draft.folder, at, windows)
                || inside(at, &draft.folder, windows)
        };
        self.0.retain(|draft| !checkouts.iter().any(|at| of(draft, at)));
    }
}

/// The folders a new draft can go into, the best first, for the next where nothing can be made in
/// one: beside the project added last, where projects usually are, a folder for them of its own.
/// Never the home folder itself nor one it is in, nor the downloads, which are cleared out, nor what
/// a program keeps its own things in, nor a project (one on the home folder takes nothing), nor a
/// repository of any kind: the draft would be a part of it. It reads the disk, so off the UI
/// thread.
pub fn drafts_folders(
    config: &Config,
    projects: &[Project],
    home: &str,
    windows: bool,
) -> Vec<PathBuf> {
    if home.is_empty() {
        return Vec::new();
    }
    let first = || Path::new(home).join(FIRST_FOLDER).to_string_lossy().into_owned();
    let downloads = Path::new(home).join("Downloads").to_string_lossy().into_owned();
    let of_project = |folder: &str| {
        let mut checkouts = projects.iter().flat_map(|p| &p.checkouts);
        checkouts.any(|c| {
            takes_what_is_in(&c.folder, home, windows) && inside(folder, &c.folder, windows)
        })
    };
    // There macOS asks the user whether the app may be in it.
    let asks = |folder: &str| cfg!(target_os = "macos") && Path::new(folder).ends_with("Documents");
    let fits = |folder: &String| {
        !inside(home, folder, windows)
            && !same_path(folder, &downloads, windows)
            && !of_a_program(folder, home)
            && !asks(folder)
            && !is_network_path(folder)
            && !of_project(folder)
            && !in_repository(folder, home, windows)
    };
    let beside = parent_of_newest(config, projects, home, windows)
        .filter(|folder| Path::new(folder).is_dir());
    let mut all: Vec<PathBuf> = Vec::new();
    for folder in beside.into_iter().chain([usual_folder(home), first()]).filter(fits) {
        let folder = PathBuf::from(folder);
        if !all.contains(&folder) {
            all.push(folder);
        }
    }
    all
}

/// Whether `folder` is where programs keep what is theirs in the `home` folder: `~/.config`, `AppData`.
fn of_a_program(folder: &str, home: &str) -> bool {
    let theirs = if cfg!(target_os = "macos") { "Library" } else { "AppData" };
    let Ok(below) = Path::new(folder).strip_prefix(home) else { return false };
    below.iter().any(|name| name == theirs || name.to_string_lossy().starts_with('.'))
}

/// Whether `folder` or one above it is a repository. The home folder may be one (for what is
/// configured in it), and what lies in it is no part of that.
fn in_repository(folder: &str, home: &str, windows: bool) -> bool {
    let above = Path::new(folder).ancestors();
    let mut above = above.take_while(|at| !same_path(&at.to_string_lossy(), home, windows));
    above.any(|at| own_git(at).is_some())
}

/// Makes the folder of a new draft in `parent`, which is made where it is not there: called by
/// `day`, with a number where that is there already or was `used` in this run. Only a folder this
/// call made is taken.
pub fn make_draft(parent: &Path, day: &str, used: &[String]) -> io::Result<PathBuf> {
    match std::fs::create_dir(parent) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let name = format!("draft-{day}");
    let mut there: Vec<String> = Vec::new();
    loop {
        let taken = |name: &str| {
            let folder = parent.join(name);
            there.iter().any(|t| t == name) || used.iter().any(|used| Path::new(used) == folder)
        };
        let free = free_folder(&name, taken);
        let folder = parent.join(&free);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => there.push(free),
            Err(e) => return Err(e),
        }
    }
}

/// Whether `folder` was a draft's, by its name: one that went with nothing in it is remembered no
/// more, but a conversation that was in it still names it. None that leads off this device.
pub fn was_draft(folder: &str) -> bool {
    let name = super::folder_name(folder);
    let Some(day) = name.strip_prefix("draft-") else { return false };
    let parts: Vec<&str> = day.split('-').collect();
    let digits = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let long: Vec<usize> = parts.iter().take(3).map(|part| part.len()).collect();
    long == [4, 2, 2]
        && parts.len() <= 4
        && parts.iter().all(digits)
        && Path::new(folder).is_absolute()
        && !is_network_path(folder)
}

/// Makes the folder of a draft that went again, where the one it was in is still there; whether this
/// call made it.
pub fn make_again(folder: &Path) -> io::Result<bool> {
    match std::fs::create_dir(folder) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && folder.is_dir() => Ok(false),
        Err(e) => Err(e),
    }
}

/// What came of taking a draft's folder away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// It was empty and is gone, or was gone already.
    Gone,
    /// Something is in it: it stays.
    Stays,
    /// Something still holds it, as a shell that is ending does.
    Held,
}

/// Takes the folder of a draft away if nothing is in it.
pub fn clear_draft(folder: &Path) -> Left {
    let mut inside = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Left::Gone,
        Err(_) => return Left::Held,
        Ok(entries) => entries,
    };
    if inside.next().is_some() {
        return Left::Stays;
    }
    drop(inside);
    // Only ever an empty one: what was put into it since keeps it.
    match std::fs::remove_dir(folder) {
        Ok(()) => Left::Gone,
        Err(e) => match e.kind() {
            ErrorKind::NotFound => Left::Gone,
            ErrorKind::DirectoryNotEmpty => Left::Stays,
            _ => Left::Held,
        },
    }
}

/// What a new project's folder has in it at the least, by the tools that make one.
const SCAFFOLDS: [&str; 16] = [
    "package.json",
    "deno.json",
    "Cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Gemfile",
    "composer.json",
    "CMakeLists.txt",
    "Makefile",
    "mix.exs",
    "pubspec.yaml",
    "Package.swift",
];

/// Whether what stands in `folder` is worth a project: a repository, what a tool sets a new project
/// up with, or several files. One level down counts too where the folder has a single one in it, as
/// after a clone. It reads the disk, so off the UI thread.
pub fn is_something(folder: &Path) -> bool {
    let Some((several, only)) = begun(folder) else { return true };
    several || only.is_some_and(|only| begun(&only).is_none())
}

/// `None`: a repository or a scaffold; else whether several things are in it, and the only folder in
/// it, if there is no more than that. What is hidden does not count.
fn begun(folder: &Path) -> Option<(bool, Option<PathBuf>)> {
    if own_git(folder).is_some() {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return Some((false, None)) };
    let mut seen = Vec::new();
    for entry in entries.take(LOOKED_AT).flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Not through a link: it may lead to a share.
        let Ok(kind) = entry.file_type() else { continue };
        if SCAFFOLDS.contains(&name.as_str()) && kind.is_file() {
            return None;
        }
        if !name.starts_with('.') && !matches!(name.as_str(), "desktop.ini" | "Thumbs.db") {
            seen.push((entry.path(), kind.is_dir()));
        }
    }
    let only = (seen.len() == 1 && seen[0].1).then(|| seen[0].0.clone());
    Some((seen.len() >= SEVERAL, only))
}

/// Whether `folder` is a repository, or what a tool set a new project up in. A few looks at the disk.
pub fn begins_here(folder: &Path) -> bool {
    own_git(folder).is_some() || SCAFFOLDS.iter().any(|name| folder.join(name).is_file())
}

/// The longest name that is suggested: an agent's title can be a whole sentence.
const SUGGESTED: usize = 40;

/// The name "Make it a project" begins with: what the agent called its work, as many whole words as
/// a row has room for, else the folder's.
pub fn suggested_name(topic: Option<&str>, folder: &str) -> String {
    let mut name = String::new();
    for word in topic.unwrap_or_default().split_whitespace() {
        let longer = name.chars().count() + 1 + word.chars().count();
        if name.is_empty() {
            name.extend(word.chars().take(SUGGESTED));
        } else if longer <= SUGGESTED {
            name = name + " " + word;
        } else {
            break;
        }
    }
    if name.is_empty() { super::folder_name(folder) } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{Checkout, GitState};

    const WINDOWS: bool = cfg!(windows);

    fn saved(drafts: &Drafts) -> Value {
        let mut json = json!({});
        drafts.save(&mut json);
        json
    }

    fn at(folder: &Path) -> String {
        folder.to_string_lossy().into_owned()
    }

    fn project(folder: &Path) -> Project {
        let own = Checkout { folder: at(folder), ..Checkout::default() };
        Project {
            id: "p".into(),
            name: "p".into(),
            folder: at(folder),
            hidden: false,
            git: GitState::Unknown,
            checkouts: vec![own],
            entries: vec!["p".into()],
        }
    }

    fn config(folder: &Path) -> Config {
        let entry = json!({ "id": "p", "rootCwd": at(folder) });
        json!({ "workspaces": [entry] }).as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_draft_that_went_is_known_by_its_name_and_made_again() {
        let root = tempfile::tempdir().unwrap();
        let made = make_draft(root.path(), "2026-12-30", &[]).unwrap();
        let second = make_draft(root.path(), "2026-12-30", &[]).unwrap();
        assert!(was_draft(&at(&made)) && was_draft(&at(&second)), "{}", second.display());
        assert_eq!(clear_draft(&made), Left::Gone);
        assert!(make_again(&made).unwrap() && made.is_dir());
        assert!(!make_again(&made).unwrap(), "it was there");
        // Not with all that it was in.
        assert!(make_again(&root.path().join("gone/draft-2026-12-30")).is_err());
        let others = ["shop", "draft-", "draft-shop", "draft-2026-12", "draft-2026-12-30-x"];
        for name in others.into_iter().chain(["draft-2026-12-30-2-1", "my-draft-2026-12-30"]) {
            assert!(!was_draft(&at(&root.path().join(name))), "{name}");
        }
        assert!(!was_draft("draft-2026-12-30"), "no whole path");
        assert!(!was_draft(r"\\server\share\draft-2026-12-30"), "off this device");
    }

    #[test]
    fn a_draft_is_kept_with_what_was_in_it() {
        let mut drafts = Drafts::default();
        assert_eq!(saved(&drafts), json!({}), "nothing is written for none");
        drafts.begin("/code/draft-1", false);
        drafts.begin("/code/draft-2", false);
        assert!(drafts.change("/code/draft-1", false, |draft| {
            draft.topic = Some("Weather page".into());
            (draft.agent, draft.account) = (Some("claude".into()), Some(String::new()));
            (draft.talk, draft.declined) = (Some("abc".into()), true);
        }));
        assert!(!drafts.change("/code/draft-1", false, |draft| draft.declined = true));
        assert_eq!(Drafts::load(Some(&saved(&drafts))), drafts);
        let names = |drafts: &Drafts| drafts.iter().map(Draft::name).collect::<Vec<_>>();
        assert_eq!(names(&drafts), ["draft-2", "Weather page"]);
        // The one gone on with is the first, with all that is known of it.
        drafts.begin("/code/draft-1", false);
        assert_eq!(names(&drafts), ["Weather page", "draft-2"]);
        assert_eq!(drafts.of("/code/draft-2/src", false).unwrap().folder, "/code/draft-2");
        assert_eq!(drafts.of("/code/draft-22", false), None);
        // One that became a project is none any more.
        drafts.prune(&[project(Path::new("/code/draft-1"))], "/home/me", false);
        assert_eq!(names(&drafts), ["draft-2"]);
        drafts.begin("/code/draft-3", false);
        drafts.prune(&[project(Path::new("/code/draft-3/app"))], "/home/me", false);
        assert_eq!(names(&drafts), ["draft-2"], "it was made in it");
        // A project on the home folder has not every folder in it.
        for home in ["/code", "/code/me"] {
            drafts.prune(&[project(Path::new("/code"))], home, false);
            assert_eq!(names(&drafts), ["draft-2"]);
        }
        drafts.forget("/code/draft-2", false);
        assert!(drafts.is_empty());
        let elsewhere = json!({ "folder": "//server/share" });
        for damaged in [json!(3), json!([1, {}, { "folder": 2 }, elsewhere])] {
            assert!(Drafts::load(Some(&json!({ "drafts": damaged }))).is_empty());
        }
    }

    #[test]
    fn it_goes_where_projects_are_and_never_into_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let made = |name: &str| {
            let folder = home.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        made("");
        let place = |config: &Config, projects: &[Project]| {
            drafts_folders(config, projects, &at(&home), WINDOWS).remove(0)
        };
        let none = Config::new();
        assert_eq!(place(&none, &[]), home.join("code"), "not the home folder itself");
        let mac = cfg!(target_os = "macos");
        let documents = made(if mac { "code" } else { "Documents" });
        assert_eq!(place(&none, &[]), documents);
        // Beside the project added last.
        let work = made("work/shop");
        assert_eq!(place(&config(&work), &[project(&work)]), home.join("work"));
        // Not in the home folder where that project is, nor in a project or a repository.
        let site = made("site");
        assert_eq!(place(&config(&site), &[project(&site)]), documents);
        let part = made("mono/part");
        std::fs::create_dir(home.join("mono/.git")).unwrap();
        assert_eq!(place(&config(&part), &[project(&part)]), documents);
        if !mac {
            assert_eq!(place(&none, &[project(&documents)]), home.join("code"));
        }
        // Nor among what programs keep, nor in a folder the home folder is in.
        let theirs = made(".config/editor");
        assert_eq!(place(&config(&theirs), &[project(&theirs)]), documents);
        let loaded = made("Downloads/site");
        assert_eq!(place(&config(&loaded), &[project(&loaded)]), documents);
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(place(&config(&other), &[project(&other)]), documents);
        // A project on the home folder, or around it, is in the way of none.
        for whole in [&home, dir.path()] {
            assert_eq!(place(&config(whole), &[project(whole)]), documents);
            let both = [Project { id: "all".into(), ..project(whole) }, project(&work)];
            assert_eq!(place(&config(&work), &both), home.join("work"));
        }
        // Where nothing can be made in the first, there is another.
        let all = drafts_folders(&config(&work), &[project(&work)], &at(&home), WINDOWS);
        assert_eq!(all[..2], [home.join("work"), documents.clone()]);
        // A home folder that is a repository holds no draft as a part of it.
        std::fs::create_dir(home.join(".git")).unwrap();
        assert_eq!(place(&none, &[]), documents);
        assert!(drafts_folders(&none, &[], "", WINDOWS).is_empty());
    }

    #[test]
    fn a_new_folder_is_its_own_and_goes_only_empty() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("code");
        let first = make_draft(&parent, "2026-12-30", &[]).unwrap();
        assert_eq!(first, parent.join("draft-2026-12-30"));
        let second = make_draft(&parent, "2026-12-30", &[]).unwrap();
        assert_eq!(second, parent.join("draft-2026-12-30-2"));
        assert_eq!(clear_draft(&first), Left::Gone);
        assert_eq!(clear_draft(&first), Left::Gone, "gone already");
        // A closed one may come back in this run: no other gets its folder.
        let third = make_draft(&parent, "2026-12-30", &[at(&first)]).unwrap();
        assert_eq!(third, parent.join("draft-2026-12-30-3"));
        std::fs::write(second.join(".note"), "kept").unwrap();
        assert_eq!(clear_draft(&second), Left::Stays);
        assert_eq!(std::fs::read_to_string(second.join(".note")).unwrap(), "kept");
        assert!(make_draft(&dir.path().join("no/such"), "2026-12-30", &[]).is_err());
    }

    #[test]
    fn it_is_something_once_a_project_could_begin_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let with = |name: &str, files: &[&str]| {
            let folder = dir.path().join(name);
            for file in files {
                let file = folder.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "").unwrap();
            }
            std::fs::create_dir_all(&folder).unwrap();
            is_something(&folder)
        };
        assert!(!with("empty", &[]));
        assert!(!with("a-try", &["index.html", "notes.md", ".hidden", ".claude/settings.json"]));
        assert!(with("several", &["index.html", "style.css", "app.js"]));
        assert!(with("scaffold", &["package.json"]));
        assert!(with("repository", &[".git/HEAD"]));
        assert!(with("cloned", &["shop/.git/HEAD"]));
        assert!(with("set-up", &["my-app/Cargo.toml", "my-app/src/main.rs"]));
        assert!(!with("one-folder", &["pictures/a.png"]));
        assert!(!is_something(&dir.path().join("gone")));
        assert!(begins_here(&dir.path().join("scaffold")));
        assert!(!begins_here(&dir.path().join("several")));
    }

    #[test]
    fn a_project_is_named_after_the_work() {
        let folder = "/code/draft-2026-12-30";
        assert_eq!(suggested_name(Some("Weather page"), folder), "Weather page");
        assert_eq!(suggested_name(Some("  "), folder), "draft-2026-12-30");
        assert_eq!(suggested_name(None, "/code/shop"), "shop");
        let long = "Build a small page that shows the weather of the next days in Berlin";
        assert_eq!(suggested_name(Some(long), folder), "Build a small page that shows the");
        assert_eq!(suggested_name(Some(&"x".repeat(90)), folder), "x".repeat(40));
    }
}
