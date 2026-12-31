//! What the tab Git finds in a folder: its changes, or why there are none to show. Off the UI
//! thread, and without a window.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use gpui::App;
use trunkr_core::home::same_path;
use trunkr_core::path_links::is_network_path;
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh_reconnect::in_words;
use trunkr_git::changes::Changes;
use trunkr_git::operation::{Kind, Operation, merge_message};
use trunkr_git::preflight;
use trunkr_git::refresh::Stamp;
use trunkr_git::remote::Standing;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, NoRepo, NoRoot, RepoAt};
use trunkr_git::status::RepoStatus;
use trunkr_git::unpushed::Unpushed;
use trunkr_git::worktrees::within;

use crate::servers::{self, Link};

/// Why the tab shows one line in place of the changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Off {
    /// Nothing is open.
    Nowhere,
    /// The pane is on another machine, and nobody knows where.
    Elsewhere,
    /// There is no connection to the server of this name.
    Offline(String),
    /// The same beside a terminal that is logged in there: ssh has a question for this one.
    NotYet(String),
    Connecting(String),
    /// It dropped and is tried again.
    Reconnecting(String),
    /// Why it did not connect.
    NoConnection(String),
    /// This device does not have the server.
    NoServer,
    /// A folder on a network share: nothing looks at one by itself.
    Share,
    Gone,
    NotRepo,
    /// A repository without files ([`NoRoot::Bare`]).
    Bare,
    NoGit,
    /// The server of this name has none.
    NoGitOn(String),
    /// The version found.
    OldGit(Option<String>),
    NoAnswer,
    /// Its git files lead out of the folder.
    Outside,
    Owner,
    Untrusted {
        root: String,
    },
    /// What git said instead.
    Failed(String),
}

/// The one button beside the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Help {
    TryAgain,
    Trust,
    /// A repository in the project's folder.
    Create,
    Connect,
    /// Connecting no more.
    Cancel,
}

impl Off {
    fn of(no: NoRepo, git: &Git, path: &str) -> Off {
        match no {
            NoRepo::No(NoRoot::NotRepo) => Off::NotRepo,
            NoRepo::No(NoRoot::Bare) => Off::Bare,
            NoRepo::No(NoRoot::NoGit) => Off::NoGit,
            NoRepo::No(NoRoot::Unknown) => Off::NoAnswer,
            NoRepo::No(NoRoot::Unsafe) => Off::Outside,
            NoRepo::No(NoRoot::Owner) => Off::Owner,
            NoRepo::No(NoRoot::NoFolder) => Off::Gone,
            NoRepo::No(NoRoot::Failed(why)) => Off::Failed(why),
            NoRepo::Untrusted { root } => Off::Untrusted { root },
            NoRepo::OldGit => Off::OldGit(git.version(path)),
        }
    }

    /// Whether the next look may well find something: what the tab shows stays until then.
    pub(crate) fn passes(&self) -> bool {
        matches!(self, Off::NoAnswer | Off::Failed(_) | Off::Connecting(_) | Off::Reconnecting(_))
    }

    /// The line.
    pub(crate) fn line(&self) -> String {
        match self {
            Off::Nowhere => "No folder open".into(),
            Off::Elsewhere => "This pane is on a server".into(),
            Off::Offline(name) => format!("Not connected to {name}"),
            Off::NotYet(_) => "Git and files are not connected yet".into(),
            Off::Connecting(name) => format!("Connecting to {name}\u{2026}"),
            Off::Reconnecting(name) => format!("Reconnecting to {name}\u{2026}"),
            // The tooltip has all that ssh said.
            Off::NoConnection(why) => visible_name(in_words(why)),
            Off::NoServer => trunkr_core::projects::NO_SERVER.into(),
            Off::Gone => "This folder is gone".into(),
            Off::NotRepo => "This folder has no Git yet".into(),
            Off::Bare => "This repository has no files of its own".into(),
            Off::NoGit => "git not found".into(),
            Off::NoGitOn(name) => format!("git not found on {name}"),
            Off::OldGit(_) => "Git 2.31 or newer is needed".into(),
            Off::NoAnswer => "git did not answer".into(),
            Off::Owner => "This folder belongs to another user".into(),
            Off::Share | Off::Outside | Off::Untrusted { .. } => "Git is off here".into(),
            Off::Failed(line) => visible_name(line),
        }
    }

    /// The way on, as a line under it.
    pub(crate) fn way_on(&self) -> Option<&'static str> {
        (*self == Off::NoGit).then_some("Install git, then start Trunkr again")
    }

    /// What its tooltip adds, for the folder `path`.
    pub(crate) fn tip(&self, path: &str) -> Option<String> {
        let shown = || visible_name(path);
        match self {
            Off::Nowhere
            | Off::NoAnswer
            | Off::Failed(_)
            | Off::NoGit
            | Off::OldGit(None)
            | Off::NoGitOn(_) => None,
            Off::Elsewhere => Some("Changes show for a project's folder on a server".into()),
            Off::Offline(name) | Off::Connecting(name) | Off::Reconnecting(name) => {
                Some(format!("On {name}: {}", shown()))
            }
            Off::NotYet(name) => Some(format!("Only the terminal is connected to {name}")),
            Off::NoConnection(why) => Some(visible_name(why)),
            Off::NoServer => Some("Add it in Settings under Servers".into()),
            Off::Share => Some("This folder is on a network share".into()),
            Off::Gone | Off::NotRepo => Some(shown()),
            Off::Bare => Some("Its worktrees show their changes".into()),
            Off::OldGit(Some(found)) => Some(format!("Found {}", visible_name(found))),
            Off::Outside => Some("Its git files name a path outside this folder".into()),
            Off::Owner => Some(format!("git config --global --add safe.directory \"{}\"", shown())),
            Off::Untrusted { root } => Some(format!(
                "{}\n{}",
                visible_name(&native(root)),
                trunkr_core::projects::TRUST_WHY
            )),
        }
    }

    pub(crate) fn help(&self) -> Option<Help> {
        match self {
            Off::NoAnswer | Off::Failed(_) | Off::NoGitOn(_) => Some(Help::TryAgain),
            Off::Offline(_) | Off::NotYet(_) | Off::NoConnection(_) => Some(Help::Connect),
            Off::Connecting(_) | Off::Reconnecting(_) => Some(Help::Cancel),
            Off::Untrusted { .. } => Some(Help::Trust),
            Off::NotRepo => Some(Help::Create),
            _ => None,
        }
    }
}

/// Why nothing can be asked on the server of SSH profile `id`. `None`: it is connected.
pub(crate) fn off_line(id: &str, cx: &App) -> Option<Off> {
    let Some(name) = servers::name(id, cx) else { return Some(Off::NoServer) };
    let beside = servers::has_login(id, cx);
    match servers::link(id, cx) {
        Link::On => None,
        Link::Off | Link::Held if beside => Some(Off::NotYet(name)),
        Link::Failed(why) if beside && why == servers::LOGIN_NEEDED => Some(Off::NotYet(name)),
        Link::Off | Link::Held => Some(Off::Offline(name)),
        Link::Connecting => Some(Off::Connecting(name)),
        Link::Retry { .. } => Some(Off::Reconnecting(name)),
        Link::Failed(why) => Some(Off::NoConnection(why)),
    }
}

/// A path as its system writes it: git has a `/` in all of them. One that begins with a single `/` is
/// a server's, on Windows.
pub(super) fn native(path: &str) -> String {
    let there = path.starts_with('/') && !path.starts_with("//");
    if cfg!(windows) && !there { path.replace('/', "\\") } else { path.to_owned() }
}

/// One look at a checkout.
pub(super) struct Found {
    pub(super) at: RepoAt,
    pub(super) changes: Arc<Changes>,
    /// `None`: git did not say.
    pub(super) operation: Option<Option<Operation>>,
    /// `None`: git did not say.
    pub(super) standing: Option<Standing>,
    /// What a push would take along. `None`: git did not say.
    pub(super) unpushed: Option<Unpushed>,
    /// The message git has for the merge that is open.
    pub(super) merge_message: Option<String>,
    /// When something was fetched last.
    pub(super) fetched: Option<SystemTime>,
    /// What git's files looked like before the look.
    pub(super) stamp: Stamp,
}

/// Looks at `path`. `whole`: it is a checkout of its own, so what git finds above it is another one's
/// (a worktree that was removed). `known` is the last look's answer: git is not asked again where the
/// repository is, unless it fails there.
pub(super) fn look(
    git: &Git,
    path: &str,
    whole: bool,
    known: Option<(RepoAt, RepoStatus)>,
    watch: &Watch,
) -> Result<Found, Off> {
    // Windows logs in to a share whose folder it looks at. On a server git says what is there.
    if git.is_here() && is_network_path(path) {
        return Err(Off::Share);
    }
    if git.is_here() && !Path::new(path).is_dir() {
        return Err(Off::Gone);
    }
    if let Some((at, status)) = known
        && let Ok(found) = look_in(git, at, &status, watch)
    {
        return Ok(found);
    }
    let at = git.repo_at(path).map_err(|no| Off::of(no, git, path))?;
    if whole && !is_own(&at, path) {
        return Err(Off::NotRepo);
    }
    look_in(git, at, &RepoStatus::default(), watch).map_err(Off::Failed)
}

/// Whether `path` is the checkout `at` itself, not a folder in it.
fn is_own(at: &RepoAt, path: &str) -> bool {
    if at.disk != Disk::Here {
        // Another spelling of it, through a link, is not below it.
        return path == at.root || !within(path, &at.root);
    }
    let real = preflight::real(Path::new(path));
    [path, &real.to_string_lossy()].iter().any(|p| same_path(&at.root, p, cfg!(windows)))
}

fn look_in(git: &Git, at: RepoAt, last: &RepoStatus, watch: &Watch) -> Result<Found, String> {
    let before = Stamp::read(&at, last);
    let changes = git.changes(&at, watch)?;
    // The stamp looks at the branch's own files, so one of another branch says nothing.
    let status = &changes.status;
    let same = status.branch == last.branch && status.upstream == last.upstream;
    let stamp = if same { before } else { Stamp::read(&at, status) };
    let standing = git.standing(&at, status.branch.as_deref()).ok();
    let unpushed = standing.as_ref().and_then(|standing| git.unpushed(&at, standing).ok());
    let operation = git.operation(&at).ok();
    let merging = operation.iter().flatten().any(|open| open.kind == Kind::Merge);
    let merge_message = merging.then(|| merge_message(&at)).flatten();
    // A fetch in the main checkout brings its worktrees the same commits. One that got no answer
    // leaves the file empty.
    let when = |dir: &Path| {
        let file = fs::symlink_metadata(dir.join("FETCH_HEAD")).ok()?;
        file.modified().ok().filter(|_| file.len() > 0)
    };
    let fetched =
        (at.disk == Disk::Here).then(|| when(&at.git_dir).max(when(&at.common_dir))).flatten();
    let changes = Arc::new(changes);
    Ok(Found { changes, at, operation, standing, unpushed, merge_message, fetched, stamp })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use trunkr_config::repair::Platform;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::trust::TrustStore;

    /// What to do without git was said on hover only.
    #[test]
    fn without_git_the_tab_says_what_to_do() {
        assert_eq!(Off::NoGit.line(), "git not found");
        assert_eq!(Off::NoGit.way_on(), Some("Install git, then start Trunkr again"));
        assert_eq!(Off::NotRepo.way_on(), None);
        assert_eq!((Off::NoGit.tip("/shop"), Off::NoGit.help()), (None, None));
    }

    /// What `look` finds in `path` when git says that its checkout is `root`; `old`: a git from before
    /// 2.31. And how often git ran.
    fn found(path: &str, root: &str, whole: bool, old: bool) -> (Result<(), Off>, usize) {
        let calls = Arc::new(Mutex::new(0));
        let (count, top) = (calls.clone(), root.to_owned());
        let run = move |call: &Call| {
            *count.lock().unwrap() += 1;
            let stdout = match () {
                _ if call.args.contains(&"--show-toplevel") => format!("{top}\ntrue\n"),
                _ if call.args.contains(&"--git-dir") && !old => format!("{top}/.git\n").repeat(2),
                _ if call.args.contains(&"--version") => "git version 2.25.1\n".into(),
                _ => String::new(),
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        };
        let mut trusted = TrustStore::open(None, Platform::current());
        trusted.trust(root);
        let git = Git::new(Box::new(run), trusted);
        let found = look(&git, path, whole, None, &Watch::default()).map(|_| ());
        let calls = *calls.lock().unwrap();
        (found, calls)
    }

    #[test]
    fn a_folder_says_why_it_has_no_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = preflight::real(dir.path());
        let inside = root.join("src");
        fs::create_dir(&inside).unwrap();
        let (root, inside) = (root.to_string_lossy(), inside.to_string_lossy());
        assert_eq!(found(&inside, &root, false, false).0, Ok(()));
        // Neither a folder that is gone nor one on a share gets a git: it could log in to that one.
        let gone = format!("{inside}/gone");
        assert_eq!(found(&gone, &root, false, false), (Err(Off::Gone), 0));
        assert_eq!(found("//server/share/app", &root, false, false), (Err(Off::Share), 0));
        // A worktree that was removed: what git finds above it is another checkout.
        assert_eq!(found(&inside, &root, true, false).0, Err(Off::NotRepo));
        assert_eq!(found(&root, &root, true, false).0, Ok(()));
        let old = Off::OldGit(Some("2.25.1".into()));
        assert_eq!(old.tip(&root).as_deref(), Some("Found 2.25.1"));
        assert_eq!(found(&inside, &root, false, true).0, Err(old));
    }

    #[test]
    fn a_failed_connection_says_what_went_wrong_in_a_few_words() {
        for (why, short) in [
            ("ssh: connect to host build.example port 22: Connection refused", "Not reachable"),
            ("me@build.example: Permission denied (publickey).", "Login failed"),
            ("Host key verification failed.", "Server not verified"),
            ("Login needed", "Login needed"),
        ] {
            let off = Off::NoConnection(why.into());
            assert_eq!((off.line(), off.tip("/srv/shop")), (short.into(), Some(why.into())));
        }
    }
}
