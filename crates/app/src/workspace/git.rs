//! What git says of each pane's folder, asked again every 10 s, and what the window does for the tab
//! Git ([`crate::git_panel`]): where it looks, the trust it asks for, a file it opens. Every git call
//! goes through [`Git`] on a background thread; in a repository the user has not trusted nothing but
//! the root probe runs. It follows the folder the shell reports after a `cd` (OSC 7). A repository is
//! trusted only after a question that names it, and says so when a pane reached it only by such a
//! report (#1139).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Task, Window, actions};
use trunkr_config::paths::TRUST_FILE;
use trunkr_config::repair::Platform;
use trunkr_core::agents::AgentDef;
use trunkr_core::folder_move::Moves;
use trunkr_core::git_names::validate_branch_name;
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{GitState, Project, trust_question};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_git::operation::first_mark;
use trunkr_git::preflight;
use trunkr_git::run::run_git;
use trunkr_git::service::{Disk, Git, NoRoot, PaneRoot, RepoAt, Trust};
use trunkr_git::status::{GitStatus, tag_text};
use trunkr_git::trust::TrustStore;
use trunkr_pulse::accounts::Vars;
use trunkr_ui::{CheckText, MenuItem, agree, agree_later, flash_refused};

use super::Workspace;
use super::projects::{from_disk, shown_folder};
use super::side_panel::{GitWhere, SideTab, SideTabView};
use crate::files_panel::OUTSIDE;
use crate::folder_move::{is_under_way, mend_worktrees, past};
use crate::git_panel::Wanted;
use crate::icons;
use crate::servers::Servers;

// The tab Git with the keyboard in the commit's message (the picker's Commit), or at one of its steps.
actions!(
    workspace,
    [
        WriteCommit,
        GitPull,
        GitPush,
        GitFetch,
        GitHistory,
        GitPullRequest,
        GitAllOfBranch,
        SwitchBranch,
    ]
);

/// How often every pane's repository is asked again, while the app is in front and while it is not.
const POLL: Duration = Duration::from_secs(10);
const BEHIND: Duration = Duration::from_secs(30);

/// What git's answers say about one pane, whose folder decides the repository: the checkout its
/// agent went to, else the folder its shell reported last, else its start folder.
#[derive(Default)]
pub(super) struct PaneGit {
    /// The folder the shell reported (OSC 7), unless that is the start folder: then `None`, so a
    /// shell that reports at every prompt does not make the folder the user opened a reported one.
    reported: Option<PathBuf>,
    /// The checkout its agent works in, where the shell under it stayed in another one.
    agent: Option<PathBuf>,
    /// The root the start folder resolved to: a report that leads back into it needs no confirm to
    /// trust it.
    spawn_root: Option<String>,
    /// The repository root once the probe answered. A verdict stays; only `Unknown` (git did not
    /// answer in time) and `Owner` (the user can name the folder safe) are asked again.
    root: Option<Result<String, NoRoot>>,
    status: Option<GitStatus>,
}

impl PaneGit {
    /// The pane's repository root, once the probe found one.
    pub(super) fn root(&self) -> Option<&str> {
        self.root.as_ref()?.as_deref().ok()
    }

    pub(super) fn status(&self) -> Option<&GitStatus> {
        self.status.as_ref()
    }

    /// How far the pane's checkout is ahead of its upstream and behind it, as the last look at it
    /// said: 0 where nobody knows.
    pub(super) fn ahead_behind(&self) -> (i64, i64) {
        match &self.status {
            Some(GitStatus::Repo(repo)) => (repo.ahead.unwrap_or(0), repo.behind.unwrap_or(0)),
            _ => (0, 0),
        }
    }

    /// The folder the shell reported, when it is not the start folder.
    pub(super) fn reported(&self) -> Option<&Path> {
        self.reported.as_deref()
    }

    /// The folder its shell goes back to when it starts again: the one it reported, but into no
    /// repository the user has not vouched for, and to no share. Any program can print a folder.
    pub(super) fn goes_back_to(&self) -> Option<&Path> {
        let safe = match &self.root {
            Some(Ok(_)) => matches!(self.status, Some(GitStatus::Repo(_))),
            Some(Err(why)) => matches!(why, NoRoot::NotRepo | NoRoot::Bare),
            None => false,
        };
        let here = |dir: &&Path| !is_network_path(&dir.to_string_lossy());
        self.reported().filter(|_| safe && self.agent.is_none()).filter(here)
    }

    /// The folders have the names `moves` gives them.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        for folder in self.reported.iter_mut().chain(&mut self.agent) {
            *folder = moves.path(folder);
        }
        let root = self.root.as_mut().and_then(|root| root.as_mut().ok());
        for root in root.into_iter().chain(&mut self.spawn_root) {
            *root = moves.now(root);
        }
    }

    /// The folder the pane that started in `start` works in.
    pub(super) fn works_in<'a>(&'a self, start: &'a Path) -> &'a Path {
        self.agent.as_deref().or(self.reported()).unwrap_or(start)
    }

    /// Where git asks for this pane, and whether that folder came from the pane's output.
    fn folder(&self, start: &Path) -> (String, bool) {
        match self.agent.as_ref().or(self.reported.as_ref()) {
            Some(dir) => (dir.to_string_lossy().into_owned(), true),
            None => (start.to_string_lossy().into_owned(), false),
        }
    }

    /// Whether the pane reached the repository `root` only through a folder its shell reported: not
    /// by a `cd` around in the one it was opened in. The start folder is probed as the pane opens;
    /// until that answered (or when it timed out), any reported root counts as reported: one word
    /// too many in the question, never one too few.
    fn only_reported(&self, root: &str) -> bool {
        let moved = self.reported.is_some() || self.agent.is_some();
        moved && self.spawn_root.as_deref() != Some(root)
    }
}

/// What a shell's report of `dir` makes the pane's reported folder: none when it is the start
/// folder as the filesystem compares names. Not resolved on disk: this runs on the UI thread at
/// every `cd`, and resolving a folder on a dead network share blocks for its timeout. Another
/// spelling (a link, `..`) reads as reported; its root still is the start folder's.
fn reported_folder(start: &Path, dir: &Path) -> Option<PathBuf> {
    let same = same_path(&start.to_string_lossy(), &dir.to_string_lossy(), cfg!(windows));
    (!same).then(|| dir.to_path_buf())
}

struct GitService(Arc<Git>);

impl gpui::Global for GitService {}

/// `git` in place of the app's own.
#[cfg(test)]
pub(super) fn use_git(git: Git, cx: &mut App) {
    cx.set_global(GitService(Arc::new(git)));
}

/// The app's one git service, made at first use. Trust comes from `repo-trust.json` in this
/// app's own folder (`--data-dir`'s for a check run).
pub(crate) fn service(cx: &mut App) -> Arc<Git> {
    if !cx.has_global::<GitService>() {
        let file = crate::config::data_dir(cx).map(|dir| dir.join(TRUST_FILE));
        let git = Git::new(Box::new(run_git), TrustStore::open(file, Platform::current()));
        cx.set_global(GitService(Arc::new(git)));
    }
    cx.global::<GitService>().0.clone()
}

/// The git of the disk a checkout is on.
pub(crate) fn service_on(disk: &Disk, cx: &mut App) -> Arc<Git> {
    match disk {
        Disk::Here => service(cx),
        Disk::Server(profile) => crate::servers::git(profile, cx),
    }
}

/// One pane as a poll round sees it.
struct Ask {
    pane: PaneId,
    cwd: String,
    /// `cwd` is a folder the shell reported.
    reported: bool,
    root: Option<Result<String, NoRoot>>,
    last: Option<GitStatus>,
}

/// What a poll round found for one pane: its root (or why it has none) and its status,
/// with the folder it asked about.
#[derive(Debug, PartialEq)]
struct Answer {
    pane: PaneId,
    cwd: String,
    reported: bool,
    root: Result<String, NoRoot>,
    status: Option<GitStatus>,
}

/// How many repositories' `git status` a poll round runs at once: each one walks a whole tree.
pub(super) const AT_ONCE: usize = 4;

/// One poll round, off the main thread: the root of each pane without a verdict yet (the probe,
/// the one call before trust), then one `git status` per repository, however many panes sit in it.
/// The statuses run [`AT_ONCE`] at a time, one thread each: a slow repository (its status may take
/// 20 s) must not hold up every other one, which show when the round ends.
fn probe(git: &Git, asks: Vec<Ask>) -> Vec<Answer> {
    let roots: Vec<Result<String, NoRoot>> = asks
        .iter()
        .map(|ask| match &ask.root {
            None | Some(Err(NoRoot::Unknown | NoRoot::Owner | NoRoot::Failed(_))) => {
                git.resolve_root(&ask.cwd)
            }
            Some(root) => root.clone(),
        })
        .collect();
    let mut wanted: HashMap<&str, Option<&GitStatus>> = HashMap::new();
    for (ask, root) in asks.iter().zip(&roots) {
        if let Ok(root) = root {
            wanted.entry(root.as_str()).or_insert(ask.last.as_ref());
        }
    }
    let wanted: Vec<(&str, Option<&GitStatus>)> = wanted.into_iter().collect();
    let mut statuses: HashMap<String, GitStatus> = HashMap::new();
    for chunk in wanted.chunks(AT_ONCE) {
        std::thread::scope(|s| {
            let running: Vec<_> = chunk
                .iter()
                .map(|&(root, last)| (root, s.spawn(move || git.status(root, last))))
                .collect();
            for (root, run) in running {
                let status = run.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                statuses.insert(root.to_owned(), status);
            }
        });
    }
    asks.into_iter()
        .zip(roots)
        .map(|(ask, root)| {
            let status = root.as_ref().ok().and_then(|root| statuses.get(root).cloned());
            Answer { pane: ask.pane, cwd: ask.cwd, reported: ask.reported, root, status }
        })
        .collect()
}

/// Takes `answer` into the pane's git state; whether that changed. What the start folder
/// resolves to is kept even when a report moved the pane meanwhile; any other answer about a
/// folder the pane has left since is dropped (the next round asks about the new one).
fn take_answer(git: &mut PaneGit, start: &Path, answer: Answer) -> bool {
    if !answer.reported
        && let Ok(root) = &answer.root
    {
        git.spawn_root = Some(root.clone());
    }
    if git.folder(start) != (answer.cwd, answer.reported) {
        return false;
    }
    let changed = git.status != answer.status;
    git.root = Some(answer.root);
    git.status = answer.status;
    changed
}

/// A branch name git takes, else the reason under the field.
pub(crate) fn branch_check() -> CheckText {
    Rc::new(|name: &str| validate_branch_name(name).map_or(Ok(()), |why| Err(why.into())))
}

/// Said where a file is to open and the tab Files has none.
const NO_FILES: &str = "Files shows no folder here";
/// Said when the pane went to another folder while the question was up.
const TRUST_CHANGED: &str = "The folder changed. Try again";

/// Asks whether the user vouches for the repository `which`, its folder and the server it is on, and
/// runs `yes` if so. `follows`: nobody asked for the question, it follows on something else the user
/// did.
pub(super) fn ask_trust(
    which: String,
    follows: bool,
    window: &mut Window,
    cx: &mut App,
    yes: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let (title, body) = trust_question(&[which]);
    let answer = move |agreed: bool, window: &mut Window, cx: &mut App| {
        if agreed {
            yes(window, cx);
        }
    };
    match follows {
        true => agree_later(window, cx, title, body, "Trust", "Not now", answer),
        false => agree(window, cx, title, body, "Trust", "Not now", answer),
    }
}

impl Workspace {
    /// Asks every pane's repository now, and [`POLL`] after each round has answered: slow repos
    /// never get a second round of git on top of the first.
    pub(super) fn start_git_poll(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(round) = this.update(cx, |ws, cx| ws.refresh_panes(None, cx)) {
                round.await;
                let _ = this.update(cx, |ws, cx| ws.look_at_drafts(cx));
                let front = cx.update(|cx| cx.active_window().is_some());
                cx.background_executor().timer(if front { POLL } else { BEHIND }).await;
            }
        })
        .detach();
    }

    /// Asks git about every pane in the background and shows what it answers.
    pub(crate) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.refresh_panes(None, cx).detach();
        // The app's own git call may have added a worktree, removed one or switched a branch.
        self.look_at_projects(cx);
        if let Some(there) = self.chosen_place().filter(|place| place.server().is_some()) {
            self.look_at_project(&there.project, true, cx);
        }
    }

    /// [`Workspace::refresh_git`] for one pane only, or for every pane; done once the answers
    /// are shown.
    pub(super) fn refresh_panes(
        &mut self,
        only: Option<PaneId>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let asks: Vec<Ask> = self
            .panes
            .iter()
            .filter(|(id, _)| only.is_none_or(|only| only == **id))
            // An SSH pane's folder is on this machine, its shell is not: git says nothing of it.
            .filter(|(_, p)| p.launch.ssh.is_none())
            .map(|(&pane, p)| {
                let (cwd, reported) = p.git.folder(&p.cwd);
                Ask { pane, cwd, reported, root: p.git.root.clone(), last: p.git.status.clone() }
            })
            // Once it has its other name.
            .filter(|ask| !is_under_way(&ask.cwd, cx))
            .collect();
        // Which shell each answer is for: a pane restarted meanwhile (switched to SSH, say)
        // under the same id must not take the old one's answer.
        let asked: HashMap<PaneId, std::time::Instant> =
            asks.iter().filter_map(|a| Some((a.pane, self.panes.get(&a.pane)?.started))).collect();
        let git = service(cx);
        let task = cx.background_executor().spawn(async move { probe(&git, asks) });
        cx.spawn(async move |this, cx| {
            let answers = task.await;
            let _ = this.update(cx, |ws, cx| {
                let mut changed = false;
                let mut told = Vec::new();
                for answer in answers {
                    // Closed or restarted while git worked.
                    let Some(p) = ws.panes.get_mut(&answer.pane) else { continue };
                    if asked.get(&answer.pane) != Some(&p.started) {
                        continue;
                    }
                    let pane = answer.pane;
                    if take_answer(&mut p.git, &p.cwd, answer) {
                        changed = true;
                        told.push(pane);
                    }
                }
                for pane in told {
                    ws.tell_ground(pane, cx);
                    let root = ws.panes.get(&pane).and_then(|p| p.git.root()).map(str::to_owned);
                    if root.is_some() {
                        ws.work_moved(root.as_deref());
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
    }

    /// The folder terminal pane `pane` works in: the checkout its agent went to, else the one its
    /// shell last reported, else where it started.
    pub(super) fn pane_folder(&self, pane: PaneId) -> Option<PathBuf> {
        let p = self.panes.get(&pane)?;
        Some(p.git.works_in(&p.cwd).to_path_buf())
    }

    /// The agent of `pane` works in the checkout on `to` now; `None`: where the shell is. Git is
    /// asked there.
    pub(super) fn agent_went(&mut self, pane: PaneId, to: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.git.agent != to) else { return };
        p.git.agent = to;
        p.git.root = None;
        self.refresh_panes(Some(pane), cx).detach();
    }

    /// The shell of `pane` reported folder `dir`: git is asked there now. The pane's menu offers
    /// nothing until git answered.
    pub(super) fn pane_reported_cwd(&mut self, pane: PaneId, dir: &Path, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        // The report of an SSH pane's shell names no folder of this machine.
        if p.launch.ssh.is_some() {
            return;
        }
        let reported = reported_folder(&p.cwd, dir);
        if p.git.reported == reported {
            return;
        }
        p.git.reported = reported;
        p.git.root = None;
        self.refresh_panes(Some(pane), cx).detach();
        self.look_after_pane(pane, Some(dir), cx);
    }

    /// `work` with the git service on a background thread, then `done` with its answer here.
    pub(super) fn in_background<T: Send + 'static>(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Git) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.in_background_on(&Disk::Here, window, cx, work, done);
    }

    /// [`Workspace::in_background`] with the git of `disk`.
    pub(super) fn in_background_on<T: Send + 'static>(
        &self,
        disk: &Disk,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Git) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let git = service_on(disk, cx);
        let task = cx.background_executor().spawn(async move { work(&git) });
        cx.spawn_in(window, async move |this, cx| {
            let mut job = Some((task.await, done));
            // In the window that asked: `update_in` gives the one that drew the workspace last,
            // which with a pane torn off can be the other one.
            let _ = cx.update(|window, cx| {
                let (answer, done) = job.take()?;
                this.update(cx, |ws, cx| done(ws, answer, window, cx)).ok()
            });
            // That window closed meanwhile: what git did is still reported.
            if let Some((answer, done)) = job {
                let _ = this.update_in(cx, |ws, window, cx| done(ws, answer, window, cx));
            }
        })
        .detach();
    }

    /// The pane menu's row for its repository: the branch, which the tab Git then shows, also for one
    /// not trusted yet. Nothing outside a repository. It says what the last poll found and runs no
    /// git.
    pub(super) fn git_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        let git = &self.panes.get(&pane)?.git;
        let this = cx.entity().downgrade();
        let open = move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |ws, cx| ws.open_git_panel(pane, window, cx));
        };
        let row = MenuItem::item("Git", open).icon(icons::BRANCH);
        match git.status.as_ref()? {
            GitStatus::Untrusted { root } => {
                Some(row.tip(format!("Git is off here until you trust {}", shown_folder(root))))
            }
            GitStatus::Repo(s) => {
                git.root()?;
                // A detached HEAD goes by its commit.
                let head = s.branch.clone().unwrap_or_else(|| s.oid.chars().take(7).collect());
                let head = visible_name(&head);
                Some(if head.is_empty() { row } else { row.right(tag_text(&head)) })
            }
            GitStatus::NotRepo | GitStatus::NoGit => None,
        }
    }

    /// The tab Git on what pane `pane` is in.
    pub(super) fn open_git_panel(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.detached.panes.contains_key(&pane) {
            // Its window has no panel: the main one shows its checkout.
            if let Some(place) = self.place_of_pane(pane) {
                self.go_to_place(place, window, cx);
            }
            let _ = self.main_window.update(cx, |_, window, _| window.activate_window());
        } else if self.active != pane {
            self.select_tab_of(pane, window, cx);
            self.activate(pane, window, cx);
        }
        self.show_tab(SideTab::Git);
        cx.notify();
    }

    pub(super) fn write_commit(
        &mut self,
        _: &WriteCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.bring_tab(SideTab::Git, window, cx) {
            return;
        }
        if let Some(panel) = self.git_panel.clone() {
            panel.update(cx, |panel, cx| panel.write_message(cx));
        }
    }

    pub(super) fn git_pull(&mut self, _: &GitPull, window: &mut Window, cx: &mut Context<Self>) {
        self.want_git(Wanted::Pull, window, cx);
    }

    pub(super) fn git_push(&mut self, _: &GitPush, window: &mut Window, cx: &mut Context<Self>) {
        self.want_git(Wanted::Push, window, cx);
    }

    pub(super) fn git_fetch(&mut self, _: &GitFetch, window: &mut Window, cx: &mut Context<Self>) {
        self.want_git(Wanted::Fetch, window, cx);
    }

    pub(super) fn git_history(
        &mut self,
        _: &GitHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.want_git(Wanted::History, window, cx);
    }

    pub(super) fn git_pull_request(
        &mut self,
        _: &GitPullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.want_git(Wanted::PullRequest, window, cx);
    }

    pub(super) fn git_all_of_branch(
        &mut self,
        _: &GitAllOfBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.want_git(Wanted::AllOfBranch, window, cx);
    }

    /// What is not committed in the checkout the user is in, and its conflicts.
    pub(super) fn git_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.want_git(Wanted::Changes, window, cx);
    }

    pub(super) fn switch_branch(
        &mut self,
        _: &SwitchBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.want_git(Wanted::Branches, window, cx);
    }

    fn want_git(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        // One that nobody sees would run once the page is left.
        if !self.bring_tab(SideTab::Git, window, cx) {
            return;
        }
        if let Some(panel) = self.git_panel.clone() {
            let at = self.git_where();
            panel.update(cx, |panel, cx| panel.want(wanted, at, cx));
        }
    }

    /// Where the tab Git looks: the checkout the user is in, else the folder of the pane that speaks
    /// for a loose tab.
    pub(super) fn git_where(&self) -> GitWhere {
        if let Some((project, checkout)) = self.chosen_spot()
            && let Some(project) = self.projects.built.get(project)
            && let Some(checkout) = project.checkouts.get(checkout)
        {
            if checkout.folder.is_empty() {
                return GitWhere::None;
            }
            if let Some(there) = ServerPlace::of_text(&checkout.folder) {
                return GitWhere::Server(there);
            }
            let (path, project) = (checkout.folder.as_str().into(), Some(project.folder.clone()));
            return GitWhere::Local { path, project, reported: false };
        }
        let pane = self.panes.get(&self.context_pane()).filter(|_| self.tabs.count() > 0);
        let Some(pane) = pane else { return GitWhere::None };
        if pane.launch.ssh.is_some() {
            return pane.launch.server_place().map_or(GitWhere::Elsewhere, GitWhere::Server);
        }
        let (path, reported) = pane.git.folder(&pane.cwd);
        GitWhere::Local { path: path.into(), project: None, reported }
    }

    /// Tells the servers' connections what is open and what the user looks at.
    pub(super) fn tell_servers(&self, cx: &mut Context<Self>) {
        let open = self.servers_in_use().collect();
        let in_view = match self.git_where() {
            GitWhere::Server(place) => Some(place.profile),
            _ => None,
        };
        Servers::in_use(open, in_view, self.servers_logged_in(), cx);
    }

    /// The connection to a server came up, dropped or was given up.
    pub(crate) fn servers_changed(&mut self, cx: &mut Context<Self>) {
        self.projects_follow_servers(cx);
        self.tell_git_panel(cx);
        if let Some(files) = self.files.clone() {
            // Who changed it may be the panel itself.
            cx.defer(move |cx| files.update(cx, |files, cx| files.servers_changed(cx)));
        }
        cx.notify();
    }

    /// What one step on a server waits for may be another thing now: its row and the tab Git say so.
    pub(crate) fn steps_moved(&self, cx: &mut Context<Self>) {
        if let Some(panel) = &self.git_panel {
            panel.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// The Claude Code of this PC with the account a new agent here would have, for a text it writes.
    /// `None`: there is none.
    pub(crate) fn claude_alone(&self) -> Result<Option<(PathBuf, Vars)>, String> {
        Ok(crate::agents::claude_alone(self.launcher.account_vars("claude")?))
    }

    pub(super) fn project_on(&self, folder: &str) -> Option<&Project> {
        self.projects.built.iter().find(|p| same_path(&p.folder, folder, cfg!(windows)))
    }

    /// The folder of the project whose own one `at` is, where a repository can be made. Not a worktree's
    /// that git lists no more, and not one a loose tab's pane went to.
    pub(crate) fn makes_repository_in(&self, at: &GitWhere) -> Option<String> {
        let folder = match at {
            GitWhere::Local { path, project: Some(_), .. } => path.to_string_lossy().into_owned(),
            GitWhere::Server(there) => there.text(),
            _ => return None,
        };
        self.project_on(&folder).map(|project| project.folder.clone())
    }

    /// Whether the checkout the tab Git shows, in `at`, may still get its project's trust: git's
    /// first look at the project runs, or the one at the worktree's own files.
    pub(crate) fn trust_on_its_way(&self, at: &GitWhere) -> bool {
        let (project, folder) = match at {
            GitWhere::Local { path, project: Some(project), .. } => {
                (self.project_on(project), path.to_string_lossy().into_owned())
            }
            GitWhere::Server(there) => (self.project_with(&there.text()), there.text()),
            _ => return false,
        };
        let Some(project) = project else { return false };
        project.git == GitState::Unknown && self.listing_error(project).is_none()
            || self.projects.is_adopting(&folder)
    }

    /// The tab Git reads again: the trust of a folder, or what git lists, changed.
    pub(super) fn tell_git_panel(&self, cx: &mut Context<Self>) {
        let Some(panel) = self.git_panel.clone() else { return };
        // Who changed it may be the panel itself.
        cx.defer(move |cx| panel.update(cx, |panel, cx| panel.look_again(cx)));
    }

    /// The user vouched for the folder the tab Git shows, and that is being written down (`done`: it
    /// was, or could not be).
    pub(super) fn tell_vouched(&self, done: bool, cx: &mut Context<Self>) {
        if let Some(panel) = self.git_panel.clone() {
            cx.defer(move |cx| panel.update(cx, |panel, cx| panel.vouched(done, cx)));
        }
    }

    /// Whether the tab Git shows a checkout of the project on `folder`.
    pub(super) fn git_shows(&self, folder: &str) -> bool {
        match self.git_where() {
            GitWhere::Local { project: Some(own), .. } => same_path(&own, folder, cfg!(windows)),
            GitWhere::Server(there) => {
                self.project_with(&there.text()).is_some_and(|project| project.folder == folder)
            }
            _ => false,
        }
    }

    /// The agent in pane `pane` stopped working: in the folder the tab Git shows it may have changed
    /// files.
    pub(super) fn agent_rested(&self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(panel) = self.git_panel.clone() else { return };
        if panel.read(cx).checkout().is_some_and(|at| self.is_on(pane, at)) {
            panel.update(cx, |panel, cx| panel.agent_rested(cx));
        }
    }

    /// Whether an agent works in the checkout `at`.
    pub(crate) fn agent_works_in(&self, at: &RepoAt, cx: &App) -> bool {
        self.panes.keys().any(|&id| self.agent_works(id, cx) && self.is_on(id, at))
    }

    /// Whether pane `id` is in the checkout `at`. Where git has not told its repository (yet), its
    /// folder decides; on a server that is the one it was opened in.
    fn is_on(&self, id: PaneId, at: &RepoAt) -> bool {
        let Some(pane) = self.panes.get(&id) else { return false };
        if let Disk::Server(profile) = &at.disk {
            let there = pane.launch.server_place().filter(|there| *there.profile == **profile);
            return there.is_some_and(|there| inside(&there.folder, &at.root, false));
        }
        match pane.git.root() {
            Some(root) => same_path(root, &at.root, cfg!(windows)),
            None => {
                let folder = self.pane_folder(id).filter(|_| pane.launch.ssh.is_none());
                folder.is_some_and(|on| inside(&on.to_string_lossy(), &at.root, cfg!(windows)))
            }
        }
    }

    /// The panes whose agent works on the files of the checkout `at`, the one on screen, and what they
    /// are called: those in the tabs of its project, or the loose ones that are in it. None on another
    /// machine, which has other files.
    pub(crate) fn agents_at(&self, at: &RepoAt, cx: &App) -> Vec<(PaneId, gpui::SharedString)> {
        // Asked as the tab draws.
        let agent = |&pane: &PaneId| self.ran_agent(pane, cx);
        let panes: Vec<PaneId> = match self.chosen_place() {
            Some(place) => self.panes_of(&place).filter(agent).collect(),
            None => (0..self.tabs.count())
                .flat_map(|index| self.panes_in_tab(index))
                .filter(|pane| agent(pane) && self.is_on(*pane, at))
                .collect(),
        };
        let on_that_disk = |id: &PaneId| {
            self.panes.get(id).is_some_and(|pane| match &at.disk {
                Disk::Here => pane.launch.ssh.is_none(),
                Disk::Server(_) => self.is_on(*id, at),
            })
        };
        panes.into_iter().filter(on_that_disk).map(|id| (id, self.pane_label(id, cx))).collect()
    }

    /// The agent that can be started in the checkout `at`, the one on screen, and be told something
    /// at once: the default one, else the first that takes it. Only on this computer.
    pub(crate) fn agent_to_tell(&self, at: &RepoAt, cx: &App) -> Option<&'static AgentDef> {
        let place = self.chosen_place().filter(|_| at.disk == Disk::Here)?;
        if !same_path(&place.folder, &at.root, cfg!(windows)) {
            return None;
        }
        crate::agents::to_start(cx)?.into_iter().find(|def| def.prompt_ready)
    }

    /// Starts that agent, with `text` as its first message.
    pub(crate) fn tell_new_agent(
        &mut self,
        at: &RepoAt,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(def), Some(place)) = (self.agent_to_tell(at, cx), self.chosen_place()) else {
            return;
        };
        if self.can_start_in(&place, window, cx) {
            self.start_told(def, &place, text, window, cx);
        }
    }

    /// The checkout in `folder` of `disk` in front, as a click on its row in the sidebar would do.
    /// `false`: no project has it.
    pub(crate) fn choose_checkout(
        &mut self,
        disk: &Disk,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(folder) = from_disk(disk, folder) else { return false };
        let there = self.projects.built.iter().enumerate().find_map(|(at, project)| {
            let on =
                |c: &trunkr_core::projects::Checkout| same_path(&c.folder, &folder, cfg!(windows));
            Some((at, project.checkouts.iter().position(on)?))
        });
        let Some(place) = there.and_then(|spot| self.place_at(spot)) else { return false };
        self.choose(place, window, cx);
        true
    }

    /// "Trust this folder…" in the tab Git, on the repository `root`: whether the user vouches for
    /// it. A project's own one brings its worktrees along. `reported`: only a program in the pane led
    /// there, and the question says so.
    pub(crate) fn ask_git_trust(
        &mut self,
        root: String,
        project: Option<&str>,
        reported: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = project.and_then(|folder| self.project_on(folder));
        if let Some(project) = project.filter(|p| p.git == GitState::Untrusted) {
            let id = project.id.clone();
            return self.ask_project_trust(&id, window, cx);
        }
        let pane = self.panes.get(&self.context_pane());
        let reported = reported && pane.is_none_or(|p| p.git.only_reported(&root));
        let from = if reported { "The program in this pane reported " } else { "" };
        let which = format!("{from}{}", shown_folder(&root));
        let this = cx.entity().downgrade();
        ask_trust(which, false, window, cx, move |window, cx| {
            let _ = this.update(cx, |ws, cx| ws.trust_root(Disk::Here, root, reported, window, cx));
        });
    }

    /// [`Workspace::ask_git_trust`] for the repository `root` on the server of SSH profile `profile`.
    /// Its programs would run there.
    pub(crate) fn ask_server_trust(
        &mut self,
        root: String,
        profile: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = ServerPlace::new(profile, &root).and_then(|at| self.project_on(&at.text()));
        if let Some(project) = own.filter(|p| p.git == GitState::Untrusted) {
            let id = project.id.clone();
            return self.ask_project_trust(&id, window, cx);
        }
        let Some(name) = crate::servers::name(profile, cx) else { return };
        let which = format!("On {name}: {}", visible_name(&root));
        let (this, disk) = (cx.weak_entity(), Disk::Server(profile.into()));
        ask_trust(which, false, window, cx, move |window, cx| {
            let _ = this.update(cx, |ws, cx| ws.trust_root(disk, root, false, window, cx));
        });
    }

    /// The user vouched for the repository `root`, which has to be one still.
    fn trust_root(
        &mut self,
        disk: Disk,
        root: String,
        reported: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let past = past(cx);
        let work = move |git: &Git| {
            if git.resolve_root(&root).as_ref() != Ok(&root) {
                return Err(TRUST_CHANGED);
            }
            match git.trust(&PaneRoot { root: root.clone(), reported }, Some(&root)) {
                // Its folder may have gone elsewhere without the app.
                Trust::Trusted(root) => {
                    mend_worktrees(git, &root, &past, &Moves::default());
                    Ok(())
                }
                Trust::Refused(why) => Err(why),
                Trust::Confirm(_) => Err(TRUST_CHANGED),
            }
        };
        self.tell_vouched(false, cx);
        self.in_background_on(&disk, window, cx, work, |ws, done, window, cx| {
            if let Err(why) = done {
                flash_refused(window, cx, why);
            }
            ws.tell_vouched(true, cx);
            ws.trust_changed(cx);
        });
    }

    /// "Stop trusting this repository", the one `at` is a checkout of: its worktrees lose the trust
    /// with it.
    pub(crate) fn stop_trusting(
        &mut self,
        at: RepoAt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.in_background_on(
            &at.disk.clone(),
            window,
            cx,
            move |git| git.distrust(&at.root),
            |ws, done, window, cx| {
                if let Err(why) = done {
                    flash_refused(window, cx, why);
                }
                ws.trust_changed(cx);
            },
        );
    }

    /// Every project is listed again, whichever of them it was about.
    fn trust_changed(&mut self, cx: &mut Context<Self>) {
        let folders: Vec<String> = self.projects.built.iter().map(|p| p.folder.clone()).collect();
        for folder in folders {
            self.project_changed(&folder, cx);
        }
        self.refresh_git(cx);
        self.tell_git_panel(cx);
    }

    /// The file `path` of the checkout `at` as Files' document over the panes, while the panel stays on
    /// Git, with `at_mark` at its first conflict mark. Only a file under the folder Files shows: that
    /// one's guards read it.
    pub(crate) fn open_from_git(
        &mut self,
        at: RepoAt,
        path: String,
        at_mark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.side_context(SideTab::Files);
        let id = context.files.clone();
        if let Disk::Server(profile) = &at.disk {
            let there = id.as_deref().and_then(ServerPlace::of_text);
            let files =
                self.files.clone().filter(|_| there.is_some_and(|t| *t.profile == **profile));
            let (Some(id), Some(files)) = (id, files) else {
                return flash_refused(window, cx, NO_FILES);
            };
            return files.update(cx, |files, cx| {
                files.set_context(&context, window, cx);
                files.open_there(&id, at.root, path, at_mark, window, cx);
            });
        }
        let root = at.root;
        let under = id.as_deref().and_then(|id| crate::files_panel::effective_root(id, cx));
        let (Some(id), Some(under)) = (id, under) else {
            return flash_refused(window, cx, NO_FILES);
        };
        let look = move |_: &Git| {
            if !Path::new(&root).join(&path).is_file() {
                return Err("The file is not there");
            }
            let real = preflight::real(&under);
            let folders = [under.to_string_lossy(), real.to_string_lossy()];
            let below = folders.iter().find_map(|folder| below(&root, &path, folder));
            let below = below.ok_or(OUTSIDE)?;
            Ok((below, at_mark.then(|| first_mark(&root, &path)).flatten()))
        };
        self.in_background(window, cx, look, move |ws, found, window, cx| {
            let (rel, line) = match found {
                Ok(found) => found,
                Err(why) => return flash_refused(window, cx, why),
            };
            let context = ws.side_context(SideTab::Files);
            // Another checkout was chosen meanwhile.
            let Some(files) = ws.files.clone().filter(|_| context.files.as_ref() == Some(&id))
            else {
                return;
            };
            files.update(cx, |files, cx| {
                files.set_context(&context, window, cx);
                files.open_at(&id, rel, line, None, window, cx);
            });
        });
    }
}

/// `path` of the repository `root`, from `folder`. `None`: it lies outside.
fn below(root: &str, path: &str, folder: &str) -> Option<String> {
    let whole = format!("{}/{path}", root.trim_end_matches('/'));
    let folder = folder.trim_end_matches(['/', '\\']);
    let under = inside(&whole, folder, cfg!(windows)) && !same_path(&whole, folder, cfg!(windows));
    // By characters: another case may take other bytes.
    under.then(|| whole.chars().skip(folder.chars().count() + 1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::ShowSideTab;
    use crate::workspace::projects::tests::{change, folders, shown, tab, window, window_in};
    use crate::workspace::pulse::tests::set_status;
    use crate::workspace::ssh_exit::wait_until_ended;
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use serde_json::json;
    use std::sync::Mutex;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::trust::ServerTrust;
    use trunkr_pulse::Status;

    use crate::git_panel::use_writer;
    use crate::servers::Link;
    use crate::workspace::side_panel::SideContext;

    mod files;
    mod finding;
    mod pulls;
    mod renames;
    mod search;
    mod talk;
    mod whole;
    mod worktrees;

    type Calls = Arc<Mutex<Vec<String>>>;

    /// A fake git: `/repo` and below is a repository, anything else is none.
    fn fake(trusted: &[&str], calls: Calls) -> Git {
        let run = Box::new(move |call: &Call| {
            let (args, cwd) = (&call.args[2..], call.cwd); // past the guard
            calls.lock().unwrap().push(format!("{cwd}: {}", args.join(" ")));
            let (code, stdout) = match args[0] {
                "rev-parse" if cwd.starts_with("/repo") => (0, "/repo\ntrue\n"),
                "rev-parse" => (128, ""),
                _ => (0, "# branch.oid a\0# branch.head main\0"),
            };
            Ok::<_, Failed>(Output { code, stdout: stdout.into(), ..Output::default() })
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        for root in trusted {
            store.trust(root);
        }
        Git::new(run, store)
    }

    /// What a pretended git knows: `git status` of each repository, and how it was called.
    #[derive(Default)]
    struct Pretend {
        status: HashMap<String, String>,
        calls: Vec<String>,
    }

    const CLEAN: &str = "# branch.oid a1\0# branch.head main\0";

    fn with(records: &str) -> String {
        format!("{CLEAN}{records}")
    }

    /// A git for repositories on real folders.
    fn pretend(repositories: &[(&String, String)], cx: &mut TestAppContext) -> Arc<Mutex<Pretend>> {
        let status =
            repositories.iter().map(|(root, status)| (root.replace('\\', "/"), status.clone()));
        let all = Arc::new(Mutex::new(Pretend { status: status.collect(), calls: Vec::new() }));
        let known = all.clone();
        let run = move |call: &Call| {
            let mut known = known.lock().unwrap();
            let verb = ["worktree", "rev-parse", "status", "diff"];
            let verb = verb.into_iter().find(|verb| call.args.contains(verb)).unwrap_or("");
            let said = call.stdin.map(String::from_utf8_lossy).unwrap_or_default().into_owned();
            known.calls.push(format!("{verb} {said}").replace('\0', " ").trim().to_owned());
            let cwd = call.cwd.replace('\\', "/");
            let Some(status) = known.status.get(&cwd) else {
                return Ok(Output { code: 128, ..Output::default() });
            };
            let stdout = match verb {
                "rev-parse" if call.args.contains(&"--show-toplevel") => format!("{cwd}\ntrue\n"),
                "rev-parse" if call.args.contains(&"--git-dir") => {
                    format!("{cwd}/.git\n{cwd}/.git\n")
                }
                "worktree" => {
                    format!("worktree {cwd}\0HEAD a1\0branch refs/heads/main\0\0")
                }
                "status" => status.clone(),
                _ => String::new(),
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        };
        let mut store = TrustStore::open(None, Platform::current());
        for (root, _) in repositories {
            store.trust(root);
        }
        cx.update(|cx| use_git(Git::new(Box::new(run), store), cx));
        all
    }

    const CHANGED: &str = "1 .M N... 100644 100644 100644 aaa aaa src/app.rs\0";

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn says(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        draw(cx);
        cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).says())
    }

    fn panel<T>(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        read: impl FnOnce(&crate::git_panel::GitPanel, &App) -> T,
    ) -> T {
        draw(cx);
        cx.update(|_, cx| read(view.read(cx).git_panel.as_ref().unwrap().read(cx), cx))
    }

    /// What the one button says, or the line in its place.
    fn button(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        panel(view, cx, |panel, cx| panel.button(cx)).expect("no checkout shows")
    }

    /// What was done or went wrong, as it is said under the button.
    fn said(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        let said = panel(view, cx, |panel, _| panel.said());
        let shows = |selector| cx.debug_bounds(selector).is_some();
        assert_eq!(said.is_some(), ["git-said", "git-problem"].into_iter().any(shows));
        said
    }

    fn message(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        panel(view, cx, |panel, cx| panel.message_says(cx))
    }

    fn to_push(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        panel(view, cx, |panel, _| panel.to_push())
    }

    /// The left button, down and up, as the `count`-th press in a row.
    fn press(
        position: gpui::Point<gpui::Pixels>,
        count: usize,
    ) -> (gpui::MouseDownEvent, gpui::MouseUpEvent) {
        let (button, modifiers) = (MouseButton::Left, Modifiers::none());
        let (click_count, first_mouse) = (count, false);
        (
            gpui::MouseDownEvent { button, position, modifiers, click_count, first_mouse },
            gpui::MouseUpEvent { button, position, modifiers, click_count },
        )
    }

    const ENTER: &str = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(at.center(), Modifiers::none());
        draw(cx);
    }

    /// A window with a project and its tab in each folder, and the panel on Git.
    fn tabs_in<'a>(
        folders: &[&String],
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let one = json!({"rows": 1, "cols": 1});
        let entry = |folder: &&String| json!({"id": folder, "rootCwd": folder, "grid": one});
        let entries = folders.iter().map(entry).collect();
        let tabs = folders.iter().zip(1..).map(|(folder, at)| tab(at, "x", folder, None));
        let (view, cx) = window(entries, tabs.collect(), cx);
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
        });
        (view, cx)
    }

    /// The app started on the data folder `data`, with `folder` in front and the panel on Git.
    fn started<'a>(
        data: &Path,
        folder: &String,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let entries = json!([{"id": folder, "rootCwd": folder, "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window_in(data, entries, vec![tab(1, "x", folder, None)], cx);
        change(&view, cx, |ws, window, cx| {
            window.activate_window();
            ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
        });
        wait_until_ended(&view, cx);
        draw(cx);
        (view, cx)
    }

    /// WHEN a project's folder is in no repository THEN the tab makes one there, once the user
    /// vouched for it, and shows its files. A loose tab's folder, which nobody added, gets none.
    #[gpui::test]
    fn a_project_without_git_gets_a_repository(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop, loose] = &folders(&dir, ["shop", "loose"]);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "a\n").unwrap();
        let store = TrustStore::open(None, Platform::current());
        let run = trunkr_git::run::run_git;
        cx.update(|cx| use_git(Git::new(Box::new(run), store), cx));
        let entries = json!([{"id": "shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}}]);
        let tabs = vec![tab(1, "x", loose, None), tab(2, "y", shop, None)];
        let (view, cx) = window(entries, tabs, cx);
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
        });
        assert_eq!(says(&view, cx), ["This folder has no Git yet"]);
        assert!(cx.debug_bounds("button:git-create").is_none(), "offered for a loose folder");
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        assert_eq!(says(&view, cx), ["This folder has no Git yet"]);
        // While it is made the tab reads, whatever a look says that began before.
        change(&view, cx, |ws, _, cx| ws.tell_vouched(false, cx));
        look_again(&view, cx);
        assert_eq!(says(&view, cx), ["Reading"]);
        change(&view, cx, |ws, _, cx| ws.tell_vouched(true, cx));
        assert_eq!(says(&view, cx), ["This folder has no Git yet"], "it could not be made");
        click("button:git-create", cx);
        let made = PathBuf::from(shop).join(".git");
        assert!(!made.exists(), "before the user said so");
        crate::workspace::pulse::tests::activate_window(cx);
        std::thread::sleep(trunkr_ui::GUARD);
        click("button:dialog-choice-1", cx);
        assert!(made.is_dir());
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
    }

    /// A step of git asked for on Home brings the panel back, so that its answer shows.
    #[gpui::test]
    fn a_step_asked_for_on_home_shows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        pretend(&[(shop, with(CHANGED))], cx);
        let (view, cx) = tabs_in(&[shop], cx);
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        change(&view, cx, |ws, window, cx| ws.git_fetch(&GitFetch, window, cx));
        assert_eq!(says(&view, cx), ["Files", "src/app.rs"]);
        cx.update(|_, cx| assert!(view.read(cx).page.is_none(), "Home covers the panel"));
    }

    /// With nothing under Home it stays, and no step waits for the user to leave it.
    #[gpui::test]
    fn a_step_asked_for_without_a_project_is_refused(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [plain] = &folders(&dir, ["plain"]);
        let (view, cx) = window(json!([]), vec![tab(1, "x", plain, None)], cx);
        change(&view, cx, |ws, window, cx| ws.close_tab_at(0, window, cx));
        let brought = change(&view, cx, |ws, window, cx| ws.bring_tab(SideTab::Git, window, cx));
        assert!(!brought);
        cx.update(|_, cx| assert!(view.read(cx).on_home()));
    }

    /// Switching tabs switches the checkout, and an answer about the one before is dropped.
    #[gpui::test]
    fn the_tab_shows_the_checkout_the_user_is_in(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop, docs, plain] = &folders(&dir, ["shop", "docs", "plain"]);
        pretend(&[(shop, with("? new.rs\0")), (docs, with(CHANGED))], cx);
        let (view, cx) = tabs_in(&[shop, docs, plain], cx);
        assert_eq!(says(&view, cx), ["Files", "new.rs"]);
        // Both are told before git answered for the first.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let panel = ws.git_panel.clone().unwrap();
                for pane in [2, 1, 3, 2] {
                    ws.select_tab_of(pane, window, cx);
                    let context = ws.side_context(SideTab::Git);
                    panel.update(cx, |panel, cx| panel.set_context(&context, window, cx));
                }
            })
        });
        cx.run_until_parked();
        assert_eq!(says(&view, cx), ["Files", "src/app.rs"]);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(3, window, cx));
        assert_eq!(says(&view, cx), ["This folder has no Git yet"]);
    }

    /// Nothing runs in a folder the user did not vouch for, and a click there asks first.
    #[gpui::test]
    fn trust_is_asked_for_in_the_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        let git = pretend(&[(shop, with(CHANGED))], cx);
        cx.update(|cx| service(cx).distrust(shop).unwrap());
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Git is off here"]);
        let ran = |what: &str| git.lock().unwrap().calls.iter().any(|call| call.contains(what));
        assert!(!ran("status") && !ran("diff"));
        click("button:git-trust", cx);
        assert_eq!(says(&view, cx), ["Git is off here"], "only a question so far");
        cx.simulate_keystrokes("enter");
        assert_eq!(says(&view, cx), ["Files", "src/app.rs"]);
        // And back.
        let at = |view: &Entity<Workspace>, cx: &App| {
            view.read(cx).git_panel.as_ref().unwrap().read(cx).checkout().unwrap().clone()
        };
        let at = cx.update(|_, cx| at(&view, cx));
        change(&view, cx, |ws, window, cx| ws.stop_trusting(at, window, cx));
        assert_eq!(says(&view, cx), ["Git is off here"]);
    }

    /// A folder on a server: why there is nothing to see, the question before git runs there, and then
    /// what changed. A drop leaves the rows.
    #[gpui::test]
    fn the_tab_shows_a_folder_on_a_server(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        pretend(&[(shop, with("? here.rs\0"))], cx);
        let (view, cx) = tabs_in(&[shop], cx);
        cx.update(|window, cx| {
            let main = window.window_handle().downcast::<Workspace>().unwrap();
            Servers::install(main, cx);
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let server = json!({"id": "p1", "name": "build-box", "host": "build.example"});
                c.insert("sshProfiles".into(), json!([server]));
                c
            });
        });
        let place = ServerPlace::new("p1", "/srv/app").unwrap();
        change(&view, cx, |ws, window, cx| {
            let git = GitWhere::Server(place);
            let context = SideContext { shown: true, git, ..SideContext::default() };
            let panel = ws.git_panel.clone().unwrap();
            panel.update(cx, |panel, cx| panel.set_context(&context, window, cx));
        });
        let link = |link: Link, git: Option<Git>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| Servers::fake("p1", link, git, cx));
            says(&view, cx)
        };
        assert_eq!(says(&view, cx), ["Not connected to build-box"]);
        assert_eq!(link(Link::Connecting, None, cx), ["Connecting to build-box\u{2026}"]);
        let refused = "me@build.example: Permission denied (publickey).";
        assert_eq!(link(Link::Failed(refused.into()), None, cx), ["Login failed"]);

        let calls = Calls::default();
        let ran = calls.clone();
        let run = move |call: &Call| {
            assert_eq!(call.cwd, "/srv/app");
            ran.lock().unwrap().push(call.args.join(" "));
            let stdout = match () {
                _ if call.args.contains(&"--show-toplevel") => "/srv/app\ntrue\n".into(),
                _ if call.args.contains(&"--git-dir") => "/srv/app/.git\n".repeat(2),
                _ if call.args.contains(&"--porcelain=v2") => with(CHANGED),
                _ => String::new(),
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        };
        let trust = ServerTrust::open(None).on("build.example");
        let git = Git::on_server(Box::new(run), trust, "p1");
        assert_eq!(link(Link::On, Some(git), cx), ["Git is off here"]);
        assert!(calls.lock().unwrap().iter().all(|call| call.contains("rev-parse")), "{calls:?}");
        click("button:git-trust", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(says(&view, cx), ["Files", "src/app.rs"]);
        // Nothing on this disk says that a ref there moved: its git is asked with every read.
        click("git-part-history", cx);
        let looks = || {
            let calls = calls.lock().unwrap();
            calls.iter().filter(|call| call.contains("refs/tags")).count()
        };
        let before = looks();
        look_again(&view, cx);
        assert_eq!(looks(), before + 1);
        click("git-part-changes", cx);
        let at = Link::Retry { at: std::time::Instant::now() };
        let rows = ["Reconnecting to build-box\u{2026}", "Files", "src/app.rs"];
        assert_eq!(link(at, None, cx), rows);
        assert_eq!(link(Link::Held, None, cx), ["Not connected to build-box"]);
    }

    /// Every file comes ticked. A press on a tick takes one out, with Shift all up to it, Space does
    /// it for the row the keys are at and the heading's for all. Ctrl+Enter commits what is ticked and
    /// nothing else, and with nothing left the keyboard is back in the pane.
    #[gpui::test]
    fn a_commit_takes_what_is_ticked(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")], cx);
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(PathBuf::from(shop).join(name), "mine\n").unwrap();
        }
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt", "c.txt", "d.txt"]);
        assert_eq!(button(&view, cx), "Commit 4 files");
        click("git-tick-b.txt", cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt out", "c.txt", "d.txt"]);
        let last = cx.debug_bounds("git-tick-d.txt").unwrap().center();
        cx.simulate_click(last, Modifiers::shift());
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt out", "c.txt out", "d.txt out"]);
        assert_eq!(button(&view, cx), "Commit 1 file");
        assert_eq!(diff(&view, cx), None, "a tick is not the row");
        change(&view, cx, |ws, window, cx| {
            let list = ws.git_panel.as_ref().unwrap().read(cx).focus();
            window.focus(&list, cx);
        });
        draw(cx);
        cx.simulate_keystrokes("down down space");
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt out", "c.txt", "d.txt out"]);
        assert_eq!(git(shop, &["diff", "--cached", "--name-only"]), "", "nothing is staged yet");

        // Without a message nothing happens but that the keyboard is in its field.
        cx.simulate_keystrokes(ENTER);
        assert_eq!(overlay(|host, _| host.last_flash(), cx).unwrap(), "Write a message first");
        cx.simulate_input("Fix the login");
        cx.simulate_keystrokes(ENTER);
        draw(cx);
        let last = || git(shop, &["log", "-1", "--name-only", "--format=%s"]);
        assert_eq!(last(), "Fix the login\n\na.txt\nc.txt");
        assert_eq!(said(&view, cx).as_deref(), Some("Committed 2 files"));
        // What was left out stays out, until it is taken in.
        assert_eq!(says(&view, cx), ["Files", "b.txt out", "d.txt out"]);
        assert_eq!(button(&view, cx), "No file is ticked");
        click("git-tick-all", cx);
        assert_eq!(says(&view, cx), ["Files", "b.txt", "d.txt"]);
        cx.simulate_input("The rest");
        cx.simulate_keystrokes(ENTER);
        draw(cx);
        assert_eq!(last(), "The rest\n\nb.txt\nd.txt");
        assert_eq!(says(&view, cx), Vec::<String>::new());
        assert!(cx.debug_bounds("git-message").is_none(), "there is nothing left to commit");
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert!(ws.panes[&1].view.read(cx).focus_handle().is_focused(window));
        });
        // Without a remote it is the last commit that can come back.
        assert_eq!(to_push(&view, cx), ["The rest"]);
        click("git-undo-commit", cx);
        assert_eq!(says(&view, cx), ["Files", "b.txt", "d.txt"]);
        assert_eq!(
            (message(&view, cx).as_str(), to_push(&view, cx)),
            ("The rest", vec!["Fix the login".into()])
        );
    }

    /// A row of the arrow's menu does what it says or nothing: an agent committed while the menu was
    /// up, and the button's next step is a push by now.
    #[gpui::test]
    fn commit_in_the_menu_never_pushes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        let first = head(shop);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-message", cx);
        cx.simulate_input("Mine");
        click("git-ways", cx);
        git(shop, &["commit", "-qam", "The agent's"]);
        look_again(&view, cx);
        assert_eq!(button(&view, cx), "Push 1");
        click("menu-row-0", cx);
        assert_eq!(overlay(|host, _| host.last_flash(), cx).unwrap(), "No file is ticked");
        assert_eq!(git(far, &["rev-parse", "main"]), first, "it was pushed");
        assert_eq!(message(&view, cx), "Mine");
    }

    /// The arrow has the other ways, and the one that was picked is the button's from then on. What is
    /// committed and not pushed stands under the files, and its Undo brings the changes and the
    /// message back.
    #[gpui::test]
    fn the_button_does_what_was_picked_last(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        let first = head(shop);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        assert_eq!(button(&view, cx), "Commit 1 and push");
        click("git-message", cx);
        cx.simulate_input("Mine");
        // Commit, Commit and push, with a pull request (not at GitHub), a line, Change last commit.
        click("git-ways", cx);
        click("menu-row-0", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Committed 1 file"));
        assert_eq!(git(far, &["rev-parse", "main"]), first, "it was pushed");
        assert_eq!(
            (button(&view, cx).as_str(), to_push(&view, cx)),
            ("Push 1", vec!["Mine".into()])
        );

        click("git-undo-commit", cx);
        assert_eq!(head(shop), first);
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
        assert_eq!(message(&view, cx), "Mine");
        assert_eq!(to_push(&view, cx), Vec::<String>::new());
        assert_eq!(button(&view, cx), "Commit 1 file");
        click("git-ways", cx);
        click("menu-row-1", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Pushed 1 commit to main"));
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(git(far, &["log", "-1", "--format=%s", "main"]), "Mine");
        assert_eq!(button(&view, cx), "Everything is pushed");
        std::fs::write(PathBuf::from(shop).join("a.txt"), "c\n").unwrap();
        look_again(&view, cx);
        assert_eq!(button(&view, cx), "Commit 1 and push");
    }

    /// Somebody else pushed meanwhile, and nobody here knew: the push says so and offers to take that
    /// in first.
    #[gpui::test]
    fn a_push_that_is_refused_offers_to_pull_first(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "b.txt", "b\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "mine\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-message", cx);
        cx.simulate_input("Mine");
        cx.simulate_keystrokes(ENTER);
        draw(cx);
        let why = "Committed 1 file. Not pushed: origin/main has new commits";
        assert_eq!(said(&view, cx).as_deref(), Some(why));
        assert_eq!(message(&view, cx), "", "its commit is made");
        click("button:git-offer", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Pulled 1, pushed 1 to main"));
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(git(shop, &["log", "-1", "--format=%s", "HEAD^2"]), "Theirs");
    }

    /// The tab asks the remote by itself when it comes into view: what is new there is the button's
    /// next step, and nothing is said of it, nor when there is no answer.
    #[gpui::test]
    fn the_tab_looks_for_news_by_itself(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "b.txt", "b\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        assert_eq!(button(&view, cx), "Everything is pushed");
        cx.update(|window, _| window.activate_window());
        cx.executor().advance_clock(Duration::from_secs(3));
        assert_eq!((button(&view, cx).as_str(), said(&view, cx)), ("Pull 1", None));
        assert!(!PathBuf::from(shop).join(".git/FETCH_HEAD").exists(), "an agent's own is lost");
        // No answer.
        std::fs::rename(far, dir.path().join("gone")).unwrap();
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "files".into() }, window, cx)
        });
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
        });
        cx.executor().advance_clock(Duration::from_secs(3));
        assert_eq!((button(&view, cx).as_str(), said(&view, cx)), ("Pull 1", None));
    }

    /// "Write" puts a message for the ticked files into the field, and undo what stood there. A second
    /// press ends it.
    #[gpui::test]
    fn claude_writes_the_message(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
        for name in ["a.txt", "b.txt"] {
            std::fs::write(PathBuf::from(shop).join(name), "mine\n").unwrap();
        }
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        assert!(cx.debug_bounds("git-write").is_none(), "there is no Claude Code here");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let briefs = asked.clone();
        cx.update(|_, cx| {
            let write = move |brief: &trunkr_git::brief::Brief, _: &_| {
                briefs.lock().unwrap().push(brief.clone());
                match briefs.lock().unwrap().len() {
                    1 => Ok("Take mine".to_owned()),
                    _ => Err("Claude is not signed in".to_owned()),
                }
            };
            use_writer(write, cx);
        });
        click("git-tick-b.txt", cx);
        click("git-message", cx);
        cx.simulate_input("so far");
        draw(cx);
        // Pressed twice before it began.
        let write = cx.debug_bounds("git-write").expect("no Write").center();
        cx.update(|window, cx| {
            for _ in 0..2 {
                let (down, up) = press(write, 1);
                window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
                window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
            }
        });
        draw(cx);
        assert_eq!(message(&view, cx), "so far");
        assert!(asked.lock().unwrap().is_empty() && said(&view, cx).is_none());

        click("git-write", cx);
        assert_eq!(message(&view, cx), "Take mine");
        let text = asked.lock().unwrap()[0].changes.clone();
        assert!(text.contains("a.txt") && !text.contains("b.txt"), "{text}");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        assert_eq!(message(&view, cx), "so far");
        click("git-write", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Claude is not signed in"));
        assert_eq!(message(&view, cx), "so far");
        assert_eq!(git(shop, &["status", "--porcelain"]), "M a.txt\n M b.txt", "it was staged");
    }

    /// A press without letting anything else run.
    fn press_now(selector: &'static str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        let (down, up) = press(at, 1);
        cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        });
        cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        });
    }

    /// What Claude still writes is no use once the message is committed, or the last commit's takes
    /// its place: it comes into neither.
    #[gpui::test]
    fn what_claude_writes_too_late_is_dropped(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        cx.update(|_, cx| use_writer(|_: &_, _: &_| Ok("Too late".to_owned()), cx));
        draw(cx);
        click("git-message", cx);
        cx.simulate_input("Mine");
        press_now("git-write", cx);
        cx.simulate_keystrokes(ENTER);
        draw(cx);
        assert_eq!(git(shop, &["log", "-1", "--format=%s"]), "Mine");
        assert_eq!(message(&view, cx), "");

        std::fs::write(PathBuf::from(shop).join("a.txt"), "c\n").unwrap();
        look_again(&view, cx);
        press_now("git-write", cx);
        press_now("git-ways", cx);
        press_now("menu-row-4", cx);
        draw(cx);
        assert_eq!(button(&view, cx), "Add 1 file to last commit");
        assert_eq!(message(&view, cx), "Mine");
    }

    /// "Change last commit" puts its message into the field and the ticked files into it; the × at the
    /// button leaves it as it is.
    #[gpui::test]
    fn the_last_commit_is_changed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        for change in [false, true] {
            // Commit, two that have no remote, a line, and this.
            click("git-ways", cx);
            click("menu-row-4", cx);
            assert_eq!(message(&view, cx), "first");
            assert_eq!(button(&view, cx), "Add 1 file to last commit");
            if change {
                cx.simulate_keystrokes(ENTER);
            } else {
                click("git-amend-cancel", cx);
                assert_eq!(
                    (message(&view, cx).as_str(), &*button(&view, cx)),
                    ("", "Commit 1 file")
                );
            }
        }
        assert_eq!(said(&view, cx).as_deref(), Some("Changed the last commit"));
        assert_eq!(git(shop, &["log", "--format=%s"]), "first");
        assert_eq!(git(shop, &["show", "HEAD:a.txt"]), "b");
        assert_eq!(says(&view, cx), Vec::<String>::new());
    }

    /// A new file's menu has git ignore it or all of its kind, and a double click opens a file.
    #[gpui::test]
    fn a_file_is_ignored_and_opened(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("run.log"), "x\n").unwrap();
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        // Staged by an agent, or by a commit that was taken back.
        git(shop, &["add", "run.log"]);
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt out", "run.log"]);
        let row = cx.debug_bounds("git-row-run.log").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        draw(cx);
        // Open diff, Open file, a line, Ignore this file, Ignore *.log.
        click("menu-row-4", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Added *.log to .gitignore"));
        assert_eq!(says(&view, cx), ["Files", ".gitignore", "a.txt"]);
        let row = cx.debug_bounds("git-row-a.txt").unwrap().center();
        for time in [1, 2] {
            let (down, up) = press(row, time);
            cx.simulate_event(down);
            cx.simulate_event(up);
        }
        draw(cx);
        let open = cx.update(|_, cx| {
            let doc = view.read(cx).files.as_ref()?.read(cx).doc_for_test();
            doc.read(cx).path().map(str::to_owned)
        });
        assert_eq!(open.as_deref(), Some("a.txt"));
        assert_eq!(diff(&view, cx), None, "the first click's diff stands beside it");
    }

    /// What git says in `folder`.
    fn git(folder: &str, args: &[&str]) -> String {
        let ran = std::process::Command::new("git").args(args).current_dir(folder).output();
        let ran = ran.unwrap();
        assert!(ran.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ran.stderr));
        String::from_utf8_lossy(&ran.stdout).trim().to_owned()
    }

    fn commit(folder: &str, file: &str, text: &str, message: &str) {
        std::fs::write(PathBuf::from(folder).join(file), text).unwrap();
        git(folder, &["add", file]);
        git(folder, &["commit", "-qm", message]);
    }

    fn make(folder: &str) {
        git(folder, &["-c", "init.defaultBranch=main", "init", "-q"]);
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@t"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            git(folder, &["config", key, value]);
        }
    }

    /// A repository in `folder` with a real git, trusted, its `files` committed.
    fn real_repository(folder: &str, files: &[(&str, &str)], cx: &mut TestAppContext) {
        make(folder);
        for (path, text) in files {
            std::fs::write(PathBuf::from(folder).join(path), text).unwrap();
        }
        git(folder, &["add", "."]);
        git(folder, &["commit", "-qm", "first"]);
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(folder);
        cx.update(|cx| use_git(Git::new(Box::new(run_git), store), cx));
    }

    fn diff(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
        draw(cx);
        cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).diff_says(cx))
    }

    /// The panel reads the checkout again, as it does by itself after a moment.
    fn look_again(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let panel = cx.update(|_, cx| view.read(cx).git_panel.clone().unwrap());
        cx.update(|_, cx| panel.update(cx, |panel, cx| panel.look_again(cx)));
        cx.run_until_parked();
        draw(cx);
    }

    /// A row shows its diff over the panes, the keys lead on through the list, an edit shows in the
    /// open one, and Esc gives the keyboard back to the pane.
    #[gpui::test]
    fn a_row_shows_what_changed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "one\ntwo\n"), ("b.txt", "b\n")], cx);
        let file = |name: &str| PathBuf::from(shop).join(name);
        std::fs::write(file("a.txt"), "one\n2\n").unwrap();
        std::fs::write(file("b.txt"), "b\nc\n").unwrap();
        std::fs::write(file("new.txt"), "n\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt", "new.txt"]);
        click("git-row-a.txt", cx);
        let shown = |rows: &[&str]| Some(rows.iter().map(|row| (*row).to_owned()).collect());
        assert_eq!(diff(&view, cx), shown(&["@Line 1", " one", "-two", "+2"]));
        let front = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let docs = view.read(cx).side.docs_in(view.read(cx).chosen_place().as_ref());
                docs.first().map(|doc| (doc.info.title.clone(), doc.info.tip.clone(), doc.active))
            })
        };
        let said = |title: &str, tip: &str| Some((title.to_owned(), tip.to_owned(), true));
        assert_eq!(front(cx), said("a.txt", "a.txt \u{b7} Changed"));
        // On through the list, where it ends too.
        cx.simulate_keystrokes("alt-right");
        assert_eq!(diff(&view, cx), shown(&["@Line 1", " b", "+c"]));
        cx.simulate_keystrokes("alt-right alt-right");
        assert_eq!(diff(&view, cx), shown(&["+n"]));
        assert_eq!(front(cx), said("new.txt", "new.txt \u{b7} New"));
        cx.simulate_keystrokes("alt-left");
        assert_eq!(front(cx), said("b.txt", "b.txt \u{b7} Changed"));
        // An agent goes on writing.
        std::fs::write(file("b.txt"), "b\nc\nd\n").unwrap();
        look_again(&view, cx);
        assert_eq!(diff(&view, cx), shown(&["@Line 1", " b", "+c", "+d"]));
        // And takes it back: the document stays, and leads on to the others.
        std::fs::write(file("b.txt"), "b\n").unwrap();
        look_again(&view, cx);
        assert_eq!(diff(&view, cx), shown(&["No changes left"]));
        cx.simulate_keystrokes("alt-right");
        assert_eq!(front(cx), said("new.txt", "new.txt \u{b7} New"));
        cx.simulate_keystrokes("escape");
        assert_eq!((diff(&view, cx), front(cx)), (None, None));
        // Back to the list, which had the keyboard before, and from there to the pane.
        let in_pane = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.read(cx).panes[&1].view.read(cx).focus_handle().is_focused(window)
            })
        };
        assert!(!in_pane(cx));
        cx.simulate_keystrokes("escape");
        assert!(in_pane(cx));
    }

    /// A drag over the text of a diff marks it from any side, and Ctrl+C copies the file's own text.
    #[gpui::test]
    fn what_is_marked_in_a_diff_is_copied(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "one\n\ttwo\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "one\n\t2 and 3\n").unwrap();
        let (_view, cx) = tabs_in(&[shop], cx);
        click("git-row-a.txt", cx);
        // The rows are the heading, "one", the line taken away and the new one.
        let right_of = |row: &'static str, cx: &mut VisualTestContext| {
            let gutter = cx.debug_bounds(row).unwrap_or_else(|| panic!("no {row}"));
            gpui::point(gutter.right() + gpui::px(1.0), gutter.center().y)
        };
        let (from, to) = (right_of("diff-gutter-1", cx), right_of("diff-gutter-3", cx));
        let far = gpui::point(to.x + gpui::px(400.0), to.y);
        let copied = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("secondary-c");
            cx.read_from_clipboard().and_then(|item| item.text())
        };
        let drag = |from, to, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            draw(cx);
        };
        let all = Some("one\n\ttwo\n\t2 and 3".to_owned());
        drag(from, far, cx);
        assert_eq!(copied(cx), all);
        // A press alone marks nothing, and nothing marked leaves the clipboard as it is.
        cx.simulate_click(from, Modifiers::none());
        assert_eq!(copied(cx), all);
        drag(far, to, cx);
        assert_eq!(copied(cx).as_deref(), Some("\t2 and 3"));
        cx.simulate_keystrokes("secondary-a");
        assert_eq!(copied(cx), all);
    }

    type HistorySays = (Vec<String>, Option<(String, Vec<String>)>);

    /// The history's rows, and the message and files of the picked commit.
    fn history(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> HistorySays {
        draw(cx);
        cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).history_says(cx))
    }

    /// The part of the window named `kind` that stands for the commit `rev`.
    fn of_commit(kind: &str, folder: &str, rev: &str) -> &'static str {
        Box::leak(format!("{kind}-{}", git(folder, &["rev-parse", rev])).into_boxed_str())
    }

    /// "Go to the commit before" in the menu of the commit `rev`: all it changed, a line, copy its hash,
    /// copy its message, a line, a branch at it, revert it, a line, and then this.
    fn go_before(rev: &str, folder: &str, cx: &mut VisualTestContext) {
        let row = cx.debug_bounds(of_commit("git-commit", folder, rev)).unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        draw(cx);
        click("menu-row-8", cx);
    }

    /// The open menu hangs off the row named `row`, wherever the pointer is.
    fn menu_at(row: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let row = cx.debug_bounds(row).expect("no such row");
        let menu = cx.debug_bounds("menu").expect("no menu");
        let below = (menu.top() - row.bottom()).abs() < gpui::px(20.0);
        let above = (row.top() - menu.bottom()).abs() < gpui::px(20.0);
        let beside = menu.left() < row.right() && menu.right() > row.left();
        assert!((below || above) && beside, "{menu:?} is not at {row:?}");
    }

    /// A commit picked by key is read a moment later. One whose checkout was left before that is
    /// read once the user is back, and not left without a word.
    #[gpui::test]
    fn a_commit_left_before_it_was_read_shows_its_files_on_return(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&dir, ["shop", "docs"]);
        real_repository(docs, &[("b.txt", "b\n")], cx);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        commit(shop, "a.txt", "2\n", "Second");
        let (view, cx) = tabs_in(&[shop, docs], cx);
        change(&view, cx, |ws, window, cx| ws.git_history(&GitHistory, window, cx));
        click(of_commit("git-commit", shop, "main"), cx);
        let picked = |cx: &mut VisualTestContext| history(&view, cx).1.map(|(said, _)| said);
        assert_eq!(picked(cx).as_deref(), Some("Second"));
        cx.simulate_keystrokes("down");
        assert_eq!(picked(cx), None, "read at once");
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        cx.executor().advance_clock(Duration::from_millis(200));
        draw(cx);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        assert_eq!(picked(cx).as_deref(), Some("first"));
    }

    /// The history lists what the branches lead to with their names, the changes above it; a commit
    /// shows its message and files, a file its diff, and the keys lead on from there.
    #[gpui::test]
    fn the_history_leads_to_a_commit_and_its_diffs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "a\n2\n").unwrap();
        commit(shop, "b.txt", "c\n", "Both\n\nWhy it was done.");
        git(shop, &["commit", "-qa", "--amend", "--no-edit"]);
        git(shop, &["branch", "login"]);
        commit(shop, "a.txt", "3\n", "Third");
        let (view, cx) = tabs_in(&[shop], cx);
        change(&view, cx, |ws, window, cx| ws.git_history(&GitHistory, window, cx));
        let rows = ["[main] Third", "[login] Both", "first"];
        assert_eq!(history(&view, cx), (rows.map(str::to_owned).to_vec(), None));

        click(of_commit("git-commit", shop, "login"), cx);
        let files = vec!["M a.txt".to_owned(), "M b.txt".to_owned()];
        let said = Some(("Both\n\nWhy it was done.".to_owned(), files));
        assert_eq!(history(&view, cx).1, said);
        // The hash is copied whole, and the parent is a link.
        click("git-history-copy", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(git(shop, &["rev-parse", "login"])));

        click("git-commit-file-a.txt", cx);
        let shown = |rows: &[&str]| Some(rows.iter().map(|row| (*row).to_owned()).collect());
        assert_eq!(diff(&view, cx), shown(&["@Line 1", " a", "+2"]));
        let tip = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let docs = ws.side.docs_in(ws.chosen_place().as_ref());
                docs.first().map(|doc| doc.info.tip.to_string())
            })
        };
        let short = &git(shop, &["rev-parse", "login"])[..7];
        assert_eq!(tip(cx), Some(format!("a.txt \u{b7} {short}")));
        // A commit is as it is: nothing of it is staged or discarded.
        assert!(cx.debug_bounds("diff-hunk-0").is_none());
        cx.simulate_keystrokes("alt-right");
        assert_eq!(diff(&view, cx), shown(&["@Line 1", "-b", "+c"]));
        assert_eq!(tip(cx), Some(format!("b.txt \u{b7} {short}")));

        // The commit's menu leads to the one before it, the first, whose file opens with Enter.
        go_before("login", shop, cx);
        let first = |cx: &mut VisualTestContext| history(&view, cx).1.map(|(said, _)| said);
        assert_eq!(first(cx).as_deref(), Some("first"));
        // The menu key opens the menu of the commit the arrows are at.
        cx.simulate_keystrokes("up");
        cx.executor().advance_clock(Duration::from_millis(200));
        assert_ne!(first(cx).as_deref(), Some("first"));
        cx.simulate_keystrokes("shift-f10");
        menu_at(of_commit("git-commit", shop, "login"), cx);
        click("menu-row-8", cx);
        assert_eq!(first(cx).as_deref(), Some("first"));
        cx.simulate_keystrokes("up up up");
        cx.executor().advance_clock(Duration::from_millis(200));
        assert_eq!(first(cx).as_deref(), Some("Third"));
        cx.simulate_keystrokes("enter");
        assert_eq!(diff(&view, cx), shown(&["@Line 1", "-a", "-2", "+3"]));
        // Esc closes the diff, then the commit, then gives the keyboard back.
        cx.simulate_keystrokes("escape");
        assert_eq!((diff(&view, cx), first(cx).as_deref()), (None, Some("Third")));
        cx.simulate_keystrokes("escape");
        assert_eq!(first(cx), None);
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|window, cx| {
            let pane = view.read(cx).panes[&1].view.read(cx).focus_handle();
            assert!(pane.is_focused(window));
        });
    }

    /// The changes stand over the history and lead to their list; what is committed anywhere in the
    /// repository comes in by itself, and "This branch" leaves the others out.
    #[gpui::test]
    fn the_history_follows_the_repository(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop, side] = &folders(&dir, ["shop", "side"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::remove_dir(side).unwrap();
        git(shop, &["worktree", "add", "-q", "-b", "agent", side]);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "mine\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-part-history", cx);
        let rows = |cx: &mut VisualTestContext| history(&view, cx).0;
        assert_eq!(rows(cx), ["Changes 1", "[main agent] first"]);
        commit(side, "b.txt", "b\n", "By the agent");
        cx.update(|window, _| window.activate_window());
        cx.executor().advance_clock(Duration::from_secs(3));
        assert_eq!(rows(cx), ["Changes 1", "[agent] By the agent", "[main] first"]);
        click("git-history-scope", cx);
        click("menu-row-1", cx);
        assert_eq!(rows(cx), ["Changes 1", "[main] first"]);
        click("git-history-changes", cx);
        assert!(cx.debug_bounds("git-row-a.txt").is_some());
        // Committed here: the changes are gone from above it.
        git(shop, &["commit", "-qam", "Mine"]);
        look_again(&view, cx);
        click("git-part-history", cx);
        assert_eq!(rows(cx), ["[main] Mine", "first"]);
    }

    /// Tab leads on from the history: over which commits it lists, to the filter, and round to the
    /// branch's name, whose list Enter opens. Esc gives the keyboard back to the name, and
    /// Shift+Tab leads back.
    #[gpui::test]
    fn tab_leads_on_from_the_history(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
        let (view, cx) = tabs_in(&[shop], cx);
        change(&view, cx, |ws, window, cx| ws.git_history(&GitHistory, window, cx));
        assert_eq!(history(&view, cx), (vec!["[main] first".to_owned()], None));
        for (keys, list) in [("tab tab tab enter", true), ("escape", false)] {
            cx.simulate_keystrokes(keys);
            draw(cx);
            assert_eq!(cx.debug_bounds("git-branches").is_some(), list, "{keys}");
        }
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab down");
        cx.executor().advance_clock(Duration::from_millis(200));
        assert!(history(&view, cx).1.is_some());
        // The commit's files come last: the second one.
        cx.simulate_keystrokes("tab tab tab tab enter");
        assert_eq!(diff(&view, cx), Some(vec!["@Line 1".to_owned(), "+b".to_owned()]));
    }

    /// Tab leads from the list to the message and on to the button under it: what one types after a
    /// Tab is the message. In a merge too, whose way out is over the list.
    #[gpui::test]
    fn a_commit_is_made_with_the_keyboard_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
        let commit_by_key = |message: &str, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| {
                let list = ws.git_panel.as_ref().unwrap().read(cx).focus();
                window.focus(&list, cx);
            });
            draw(cx);
            let all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
            cx.simulate_keystrokes(&format!("tab {all}"));
            cx.simulate_input(message);
            draw(cx);
            cx.simulate_keystrokes("tab enter");
            draw(cx);
            assert_eq!(git(shop, &["log", "-1", "--format=%s"]), message);
        };
        commit_by_key("Fix the cart", cx);

        git(shop, &["checkout", "-qb", "side", "HEAD^"]);
        commit(shop, "b.txt", "b\n", "Theirs");
        git(shop, &["checkout", "-q", "main"]);
        git(shop, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
        look_again(&view, cx);
        assert!(cx.debug_bounds("button:git-abort").is_some(), "no merge");
        commit_by_key("Take theirs in", cx);
        assert_eq!(git(shop, &["log", "-1", "--format=%s", "HEAD^2"]), "Theirs");
    }

    /// Tab in the branch list closes it and goes on from the branch's name: to the refresh, and then
    /// to the menu beside it. Shift+Tab closes it too.
    #[gpui::test]
    fn tab_closes_the_branch_list_and_goes_on_from_its_name(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        let (_view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        for key in ["shift-tab", "tab"] {
            click("git-branch", cx);
            assert!(cx.debug_bounds("git-branches").is_some());
            cx.simulate_keystrokes(key);
            draw(cx);
            assert!(cx.debug_bounds("git-branches").is_none(), "{key}");
        }
        assert!(cx.debug_bounds("menu-row-0").is_none());
        cx.simulate_keystrokes("tab enter");
        draw(cx);
        assert!(cx.debug_bounds("menu-row-0").is_some(), "the menu beside the refresh");
    }

    /// git, with `file` as the settings of its user, never this PC's. It finds an address by itself, as
    /// on a computer whose name has a domain.
    fn with_global(file: &Path) -> trunkr_git::run::Run {
        let file: &'static str = Box::leak(file.to_str().unwrap().to_owned().into_boxed_str());
        Box::new(move |call| {
            let found = ("EMAIL", "root@srv1.example.net");
            let own = [("GIT_CONFIG_GLOBAL", file), ("GIT_CONFIG_NOSYSTEM", "1"), found];
            let env: Vec<_> = call.opts.env.iter().copied().chain(own).collect();
            let opts = trunkr_git::run::Opts { env: env.leak(), ..*call.opts };
            run_git(&Call { opts: &opts, ..*call })
        })
    }

    /// A commit by somebody git does not know asks who that is, and is made once that is said. Until
    /// then nothing is staged for it, and then it is of what was there at the press, whatever an agent
    /// made since and whichever folder shows by now.
    #[gpui::test]
    fn a_commit_asks_who_commits_where_git_does_not_know(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop, plain] = &folders(&dir, ["shop", "plain"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        for key in ["user.name", "user.email"] {
            git(shop, &["config", "--unset", key]);
        }
        let theirs = dir.path().join("gitconfig");
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(shop);
        cx.update(|cx| use_git(Git::new(with_global(&theirs), store), cx));
        std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
        let (view, cx) = tabs_in(&[shop, plain], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
        click("git-message", cx);
        cx.simulate_input("Fix the cart");
        draw(cx);
        let commits = |cx: &mut VisualTestContext| {
            click("git-next", cx);
            assert_eq!(question(cx).as_deref(), Some("Who commits?"));
        };
        commits(cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(question(cx), None);
        assert_eq!(says(&view, cx), ["Files", "a.txt"], "something is staged");

        commits(cx);
        cx.simulate_input("Ada L");
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(question(cx).is_some(), "an email is missing");
        std::fs::write(PathBuf::from(shop).join(".env"), "KEY=1\n").unwrap();
        look_again(&view, cx);
        assert_eq!(says(&view, cx), ["Files", ".env", "a.txt"]);
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(2, window, cx);
            let context = ws.side_context(SideTab::Git);
            let panel = ws.git_panel.clone().unwrap();
            panel.update(cx, |panel, cx| panel.set_context(&context, window, cx));
        });
        // The keyboard is in the field that is wrong.
        cx.simulate_input("ada@example.org");
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(question(cx), None);
        assert_eq!(says(&view, cx), ["This folder has no Git yet"]);
        let last = git(shop, &["log", "-1", "--name-only", "--format=%an <%ae> %s"]);
        assert_eq!(last, "Ada L <ada@example.org> Fix the cart\n\na.txt");
    }

    /// A sync that joins the commits of both sides makes one, so it asks who that is too: before
    /// anything is merged or pushed, and goes on once it is said.
    #[gpui::test]
    fn a_sync_asks_who_commits_where_git_does_not_know(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "b.txt", "theirs\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        git(shop, &["fetch", "-q"]);
        for key in ["user.name", "user.email"] {
            git(shop, &["config", "--unset", key]);
        }
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(shop);
        let theirs = dir.path().join("gitconfig");
        cx.update(|cx| use_git(Git::new(with_global(&theirs), store), cx));
        let (mine, there) = (head(shop), git(far, &["rev-parse", "main"]));
        let (view, cx) = tabs_in(&[shop], cx);
        let sync = |cx: &mut VisualTestContext| {
            assert_eq!(button(&view, cx), "Sync");
            click("git-next", cx);
            assert_eq!(question(cx).as_deref(), Some("Who commits?"));
            assert_eq!(
                (head(shop), git(far, &["rev-parse", "main"])),
                (mine.clone(), there.clone())
            );
        };
        sync(cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!((question(cx), head(shop)), (None, mine.clone()));

        sync(cx);
        cx.simulate_input("Ada L");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("ada@example.org");
        assert_eq!(yes_says(cx).as_deref(), Some("Sync"), "as the button that was pressed");
        click("button:dialog-choice-1", cx);
        assert_eq!(question(cx), None);
        assert_eq!(git(shop, &["log", "-1", "--format=%an <%ae>"]), "Ada L <ada@example.org>");
        assert_eq!(git(shop, &["rev-parse", "HEAD^1", "HEAD^2"]), format!("{mine}\n{there}"));
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(said(&view, cx).as_deref(), Some("Pulled 1, pushed 1 to main"));
    }

    /// WHEN git knows nobody and the button commits and pushes THEN the question's yes says both.
    #[gpui::test]
    fn who_commits_says_that_it_pushes_too(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        for key in ["user.name", "user.email"] {
            git(shop, &["config", "--unset", key]);
        }
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(shop);
        let theirs = dir.path().join("gitconfig");
        cx.update(|cx| use_git(Git::new(with_global(&theirs), store), cx));
        std::fs::write(PathBuf::from(shop).join("a.txt"), "mine\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(button(&view, cx), "Commit 1 and push");
        click("git-message", cx);
        cx.simulate_input("Mine");
        click("git-next", cx);
        assert_eq!(question(cx).as_deref(), Some("Who commits?"));
        assert_eq!(yes_says(cx).as_deref(), Some("Commit and push"));
        cx.simulate_input("Ada L");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("ada@example.org");
        click("button:dialog-choice-1", cx);
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
    }

    /// "New branch here…" makes it at the commit and stays on the one that is checked out.
    #[gpui::test]
    fn a_branch_is_made_at_a_commit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        let first = head(shop);
        commit(shop, "a.txt", "b\n", "Second");
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-part-history", cx);
        let row = cx.debug_bounds(of_commit("git-commit", shop, "HEAD^")).unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        draw(cx);
        // Show all changes, a line, Copy hash, Copy message, a line, New branch here.
        click("menu-row-3", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("first"));
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        draw(cx);
        click("menu-row-5", cx);
        assert_eq!(question(cx), Some(format!("New branch at {}", &first[..7])));
        cx.simulate_input("old");
        cx.simulate_keystrokes("enter");
        assert_eq!(history(&view, cx).0, ["[main] Second", "[old] first"]);
        assert_eq!(git(shop, &["rev-parse", "old"]), first);
        assert_eq!(git(shop, &["branch", "--show-current"]), "main");
    }

    /// The next pages come in on the way down, and a parent that is far below is read and picked.
    #[gpui::test]
    fn a_parent_far_below_is_read_and_picked(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        // 3,000 in a line, and beside it one from the first of them.
        let mut lines = String::new();
        let mut commit = |mark: usize, branch: &str, from: &str| {
            let head = format!("commit refs/heads/{branch}\nmark :{mark}\n");
            let who = format!("committer t <t@t> {} +0000\n", 1_800_000_000 + mark);
            let said = format!("Number {mark}");
            lines += &format!("{head}{who}data {}\n{said}\n{from}\n", said.len());
        };
        commit(1, "main", "from refs/heads/main^0\n");
        (2..=3_000).for_each(|mark| commit(mark, "main", ""));
        commit(3_001, "side", "from :1\n");
        let file = dir.path().join("commits");
        std::fs::write(&file, lines).unwrap();
        let ran = std::process::Command::new("git")
            .args(["fast-import", "--quiet"])
            .current_dir(shop)
            .stdin(std::fs::File::open(&file).unwrap())
            .status();
        assert!(ran.unwrap().success());
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-part-history", cx);
        let (rows, _) = history(&view, cx);
        assert_eq!((rows.len(), rows[0].as_str()), (1_001, "[side] Number 3001"));
        assert_eq!(rows[1_000], "End");
        click(of_commit("git-commit", shop, "side"), cx);
        go_before("side", shop, cx);
        let (rows, picked) = history(&view, cx);
        assert_eq!((rows.len(), rows[3_001].as_str()), (3_002, "first"));
        assert_eq!(picked.unwrap().0, "Number 1");
        let row = cx.debug_bounds(of_commit("git-commit", shop, "side^"));
        assert!(row.is_some(), "it is not in view");
    }

    #[gpui::test]
    fn a_repository_without_a_commit_has_no_history(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        make(shop);
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(shop);
        cx.update(|cx| use_git(Git::new(Box::new(run_git), store), cx));
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-part-history", cx);
        assert_eq!(history(&view, cx), (vec![], None));
        commit(shop, "a.txt", "a\n", "first");
        look_again(&view, cx);
        assert_eq!(history(&view, cx).0, ["[main] first"]);
    }

    /// A button at each change leaves it out of the commit or takes it in: git's index has what goes
    /// in, the file itself stays as it is.
    #[gpui::test]
    fn one_change_of_a_file_is_left_out(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        let text: String = (1..=30).map(|n| format!("{n}\n")).collect();
        real_repository(shop, &[("a.txt", &text), ("b.txt", "b\n")], cx);
        let edited = text.replace("\n2\n", "\ntwo\n").replace("\n29\n", "\nlast\n");
        std::fs::write(PathBuf::from(shop).join("a.txt"), &edited).unwrap();
        std::fs::write(PathBuf::from(shop).join("b.txt"), "c\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        click("git-row-a.txt", cx);
        let changed = |cx: &mut VisualTestContext| {
            let rows = diff(&view, cx).unwrap().into_iter();
            rows.filter(|row| row.starts_with(['+', '-'])).collect::<Vec<_>>()
        };
        assert_eq!(changed(cx), ["-2", "+two", "-29", "+last"]);
        click("diff-hunk-1", cx);
        assert_eq!(changed(cx), ["-2", "+two"], "what goes in still");
        // The other file is as it was: ticked, and nothing of it staged.
        assert_eq!(says(&view, cx), ["Files", "a.txt in part", "b.txt"]);
        assert_eq!(git(shop, &["diff", "--cached", "--name-only"]), "a.txt");
        click("diff-side-out", cx);
        assert_eq!(changed(cx), ["-29", "+last"]);
        click("diff-hunk-0", cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt"]);
        assert_eq!(changed(cx), ["-2", "+two", "-29", "+last"], "all of it goes in again");
        click("git-tick-a.txt", cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt out", "b.txt"]);
        assert_eq!(std::fs::read_to_string(PathBuf::from(shop).join("a.txt")).unwrap(), edited);
    }

    /// Discard asks first, and a no changes nothing. Undo on the message brings every file back as it
    /// was.
    #[gpui::test]
    fn what_was_discarded_comes_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("gone.txt", "g\n")], cx);
        let file = |name: &str| PathBuf::from(shop).join(name);
        std::fs::write(file("a.txt"), "mine\n").unwrap();
        std::fs::write(file("new.txt"), "all mine\n").unwrap();
        std::fs::remove_file(file("gone.txt")).unwrap();
        let read = |name: &str| std::fs::read_to_string(file(name)).ok();
        let all = |cx: &mut VisualTestContext| {
            draw(cx);
            (read("a.txt"), read("new.txt"), read("gone.txt"))
        };
        let text = |text: &str| Some(text.to_owned());
        let mine = (text("mine\n"), text("all mine\n"), None);
        let (view, cx) = tabs_in(&[shop], cx);
        let rows = ["Files", "a.txt", "gone.txt", "new.txt"];
        assert_eq!(says(&view, cx), rows);
        click("git-discard-all", cx);
        // Cancel has the keyboard.
        cx.simulate_keystrokes("enter");
        assert_eq!(all(cx), mine);
        click("git-discard-all", cx);
        cx.simulate_keystrokes("tab enter");
        assert_eq!(all(cx), (text("a\n"), None, text("g\n")));
        assert_eq!(says(&view, cx), Vec::<String>::new());
        assert_eq!(said(&view, cx).as_deref(), Some("Discarded 3 files"));
        click("git-offer", cx);
        assert_eq!(all(cx), mine);
        assert_eq!(says(&view, cx), rows);
        // A row's own.
        let row = cx.debug_bounds("git-row-a.txt").expect("no row");
        cx.simulate_mouse_move(row.center(), None, Modifiers::none());
        draw(cx);
        click("git-discard-a.txt", cx);
        cx.simulate_keystrokes("tab enter");
        assert_eq!(all(cx), (text("a\n"), text("all mine\n"), None));
    }

    /// `shop` with `a.txt` on `main`, which `far` has too: a repository on this disk as its remote.
    /// And `other`, somebody else's clone.
    fn with_remote([shop, far, other]: &[String; 3], cx: &mut TestAppContext) {
        real_repository(shop, &[("a.txt", "a\n")], cx);
        git(far, &["-c", "init.defaultBranch=main", "init", "-q", "--bare"]);
        git(shop, &["remote", "add", "origin", far]);
        make(other);
        git(other, &["remote", "add", "origin", far]);
    }

    fn head(folder: &str) -> String {
        git(folder, &["rev-parse", "HEAD"])
    }

    fn hover(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_mouse_move(at.center(), None, Modifiers::none());
        draw(cx);
    }

    fn overlay<T>(
        read: impl Fn(&trunkr_ui::OverlayHost, &App) -> T,
        cx: &mut VisualTestContext,
    ) -> T {
        cx.update(|window, cx| {
            let host = trunkr_ui::OverlayHost::for_window(window, cx).unwrap();
            read(host.read(cx), cx)
        })
    }

    /// What the button of the dialog that is open says, the one that goes on.
    fn yes_says(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, _| window.record_painted_text(true));
        draw(cx);
        let yes = cx.debug_bounds("button:dialog-choice-1")?;
        cx.update(|window, _| {
            let on = |line: &&gpui::PaintedText| yes.contains(&line.bounds.center());
            window.painted_text().iter().rev().find(on).map(|line| line.text.to_string())
        })
    }

    fn question(cx: &mut VisualTestContext) -> Option<String> {
        overlay(|host, cx| host.top_dialog_title(cx).map(|title| title.to_string()), cx)
    }

    /// The one button leads from a branch nobody else has to one that is in step with the remote.
    #[gpui::test]
    fn a_branch_is_published_pushed_and_pulled(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(button(&view, cx), "Publish branch");
        click("git-next", cx);
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(git(shop, &["rev-parse", "--abbrev-ref", "main@{upstream}"]), "origin/main");
        assert_eq!(said(&view, cx).as_deref(), Some("Published main"));
        assert_eq!(button(&view, cx), "Everything is pushed");

        commit(shop, "a.txt", "b\n", "Mine");
        look_again(&view, cx);
        assert_eq!(
            (button(&view, cx).as_str(), to_push(&view, cx)),
            ("Push 1", vec!["Mine".into()])
        );
        click("git-next", cx);
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(said(&view, cx).as_deref(), Some("Pushed 1 commit to main"));

        // Somebody else goes on. The panel learns of it by a fetch only.
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "a.txt", "c\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        look_again(&view, cx);
        assert_eq!(button(&view, cx), "Everything is pushed");
        click("git-fetch", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("1 commit new on origin/main"));
        assert_ne!(head(shop), head(other), "a fetch changes no file");
        assert_eq!(button(&view, cx), "Pull 1");
        click("git-next", cx);
        assert_eq!(head(shop), head(other));
        assert_eq!(said(&view, cx).as_deref(), Some("Pulled 1 commit"));
        assert_eq!(says(&view, cx), Vec::<String>::new());
    }

    /// A menu's rows are about the checkout and the branch it was opened on, whatever an agent does
    /// while it is open.
    #[gpui::test]
    fn an_open_menu_does_nothing_to_another_checkout_or_branch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        commit(other, "a.txt", "a\n", "first");
        let mut store = TrustStore::open(None, Platform::current());
        for folder in [shop, other] {
            store.trust(folder);
        }
        cx.update(|cx| use_git(Git::new(Box::new(run_git), store), cx));
        for folder in [shop, other] {
            std::fs::write(PathBuf::from(folder).join("a.txt"), "at work\n").unwrap();
        }
        let (view, cx) = tabs_in(&[shop, other], cx);
        let to = |pane, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.select_tab_of(pane, window, cx));
            draw(cx);
        };
        let flash = |cx: &mut VisualTestContext| overlay(|host, _| host.last_flash(), cx).unwrap();
        to(1, cx);
        // "Put aside for later", as the tab goes along with the agent.
        let stash = "menu-row-7";
        click("git-more", cx);
        to(2, cx);
        click(stash, cx);
        assert_eq!(flash(cx), "Another folder shows by now");
        assert_eq!(git(other, &["stash", "list"]), "");
        to(1, cx);
        click("git-more", cx);
        click(stash, cx);
        assert_ne!(git(shop, &["stash", "list"]), "");

        // "Publish branch" with two remotes, as the agent goes to another branch.
        git(shop, &["remote", "rename", "origin", "me"]);
        git(shop, &["remote", "add", "you", far]);
        git(shop, &["checkout", "-q", "-b", "login"]);
        commit(shop, "a.txt", "b\n", "Login");
        look_again(&view, cx);
        click("git-next", cx);
        git(shop, &["checkout", "-q", "-b", "other"]);
        look_again(&view, cx);
        click("menu-row-0", cx);
        assert_eq!(flash(cx), "The branch moved on. Look again");
        assert_eq!(git(far, &["branch"]), "");
    }

    /// Both sides changed the same line: a pull stops at the conflict and says so, the row's menu
    /// resolves it, and the button makes the merge's commit and pushes it. Nothing else starts
    /// meanwhile.
    #[gpui::test]
    fn a_pull_that_meets_other_commits_is_merged(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "a.txt", "theirs\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        let (view, cx) = tabs_in(&[shop], cx);
        let pull = |cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.git_pull(&GitPull, window, cx));
            draw(cx);
        };
        pull(cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Both sides changed the same lines"));
        assert_eq!(says(&view, cx), ["Problem", "Conflicts 1", "a.txt"]);
        assert_eq!(button(&view, cx), "Resolve the conflicts first");
        assert!(cx.debug_bounds("git-all-done").is_none(), "it looks done");
        pull(cx);
        assert_eq!(overlay(|host, _| host.last_flash(), cx).unwrap(), "Finish the merge first");
        // Its button is there without the pointer on the row.
        click("button:git-resolve-a.txt", cx);
        click("menu-row-1", cx);
        assert_eq!(std::fs::read_to_string(PathBuf::from(shop).join("a.txt")).unwrap(), "theirs\n");
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
        // The message is git's.
        assert_eq!(button(&view, cx), "Commit merge and push");
        click("git-next", cx);
        assert_eq!(git(shop, &["rev-parse", "HEAD^2"]), head(other));
        assert_eq!(git(far, &["rev-parse", "main"]), head(shop));
        assert_eq!(says(&view, cx), Vec::<String>::new());
    }

    /// WHEN what went wrong is put right in a terminal THEN the red line goes with the next look at the
    /// checkout, and not before.
    #[gpui::test]
    fn what_went_wrong_is_said_until_it_is_over(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        let (view, cx) = tabs_in(&[shop], cx);
        let away = dir.path().join("away");
        std::fs::rename(far, &away).unwrap();
        let none = Some("The remote was not found");

        // A push.
        click("git-next", cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        commit(shop, "b.txt", "b\n", "More");
        look_again(&view, cx);
        assert_eq!((said(&view, cx).as_deref(), &*button(&view, cx)), (none, "Push 2"));
        std::fs::rename(&away, far).unwrap();
        git(shop, &["push", "-q"]);
        look_again(&view, cx);
        assert_eq!((said(&view, cx), &*button(&view, cx)), (None, "Everything is pushed"));
        assert!(cx.debug_bounds("git-all-done").is_some());

        // A fetch.
        std::fs::rename(far, &away).unwrap();
        click("git-fetch", cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        look_again(&view, cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        // One in a terminal that fails too.
        let again = std::process::Command::new("git").arg("fetch").current_dir(shop).output();
        assert!(!again.unwrap().status.success());
        look_again(&view, cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        std::fs::rename(&away, far).unwrap();
        git(shop, &["fetch", "-q"]);
        look_again(&view, cx);
        assert_eq!(said(&view, cx), None);
        // One that a push in a terminal answered: the line may ask for just that.
        commit(shop, "c.txt", "c\n", "Even more");
        look_again(&view, cx);
        std::fs::rename(far, &away).unwrap();
        click("git-fetch", cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        std::fs::rename(&away, far).unwrap();
        git(shop, &["push", "-q"]);
        look_again(&view, cx);
        assert_eq!((said(&view, cx), &*button(&view, cx)), (None, "Everything is pushed"));

        // A conflict, resolved by an agent.
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "a.txt", "theirs\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        commit(shop, "a.txt", "mine again\n", "Mine again");
        change(&view, cx, |ws, window, cx| ws.git_pull(&GitPull, window, cx));
        assert_eq!(said(&view, cx).as_deref(), Some("Both sides changed the same lines"));
        look_again(&view, cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Both sides changed the same lines"));
        std::fs::write(PathBuf::from(shop).join("a.txt"), "both\n").unwrap();
        git(shop, &["add", "a.txt"]);
        look_again(&view, cx);
        assert_eq!((said(&view, cx), &*button(&view, cx)), (None, "Commit merge and push"));
    }

    /// WHEN a press on the button fails and the pointer rests on it THEN no tooltip comes up by itself,
    /// and the one for a pointer that moves stands clear of the line that says why.
    #[gpui::test]
    fn the_buttons_tooltip_never_covers_what_went_wrong(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        std::fs::rename(far, dir.path().join("away")).unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(button(&view, cx), "Push 1");
        let at = cx.debug_bounds("git-next").unwrap().center();
        let over = gpui::point(at.x + gpui::px(20.0), at.y);
        let tip = |to, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(to, None, Modifiers::none());
            draw(cx);
            // The tooltip's delay is on the real clock.
            std::thread::sleep(Duration::from_millis(400));
            draw(cx);
            cx.debug_bounds("tooltip")
        };
        assert!(tip(at, cx).is_some(), "it has none");
        click("git-next", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("The remote was not found"));
        assert_eq!(tip(at, cx), None, "it came up by itself");
        let (tip, line) = (tip(over, cx).unwrap(), cx.debug_bounds("git-problem").unwrap());
        assert!(!tip.intersects(&line), "{tip:?} over {line:?}");
    }

    /// A rebase that stops can be aborted, after a question, or taken to its end.
    #[gpui::test]
    fn a_rebase_goes_back_or_on(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, _, other] = all;
        git(shop, &["push", "-q", "-u", "origin", "main"]);
        git(other, &["pull", "-q", "origin", "main"]);
        commit(other, "a.txt", "theirs\n", "Theirs");
        git(other, &["push", "-q", "origin", "HEAD:main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        git(shop, &["fetch", "-q"]);
        let before = head(shop);
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        let rebase = |cx: &mut VisualTestContext| {
            // Merge and push, Rebase and push.
            assert_eq!(button(&view, cx), "Sync");
            click("git-ways", cx);
            click("menu-row-1", cx);
            assert_eq!(says(&view, cx), ["Problem", "Conflicts 1", "a.txt"]);
            assert!(cx.debug_bounds("git-message").is_none(), "the commits are git's");
        };
        rebase(cx);
        click("button:git-abort", cx);
        assert_eq!(question(cx).as_deref(), Some("Abort the rebase?"));
        cx.simulate_keystrokes("tab enter");
        draw(cx);
        assert_eq!((head(shop), says(&view, cx)), (before, Vec::new()));
        rebase(cx);
        // Marked resolved with the marks still in it: that is asked.
        // Its button is there without the pointer on the row.
        click("button:git-resolve-a.txt", cx);
        click("menu-row-2", cx);
        assert_eq!(question(cx).as_deref(), Some("Conflict marks are still in a.txt"));
        cx.simulate_keystrokes("escape");
        assert_eq!(says(&view, cx), ["Conflicts 1", "a.txt"]);
        // My commit's side.
        // Its button is there without the pointer on the row.
        click("button:git-resolve-a.txt", cx);
        click("menu-row-1", cx);
        click("button:git-continue", cx);
        assert_eq!(git(shop, &["log", "--format=%s"]), "Mine\nTheirs\nfirst");
        assert_eq!(std::fs::read_to_string(PathBuf::from(shop).join("a.txt")).unwrap(), "mine\n");
        assert_eq!(git(shop, &["status", "--porcelain"]), "");
    }

    /// WHEN a merge is aborted that other work was staged in THEN the question names that work, and it can
    /// be brought back.
    #[gpui::test]
    fn what_is_no_part_of_a_merge_is_named_and_comes_back(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::shown;
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
        git(shop, &["checkout", "-qb", "feat"]);
        commit(shop, "a.txt", "theirs\n", "Theirs");
        git(shop, &["checkout", "-q", "main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        let mut merge = std::process::Command::new("git");
        let merge = merge.args(["merge", "feat"]).current_dir(shop).output().unwrap();
        assert!(!merge.status.success());
        let at = |name: &str| PathBuf::from(shop).join(name);
        let (view, cx) = tabs_in(&[shop], cx);
        // Nothing else is there: nothing more is said.
        click("button:git-abort", cx);
        let has = |text: &str, cx: &mut VisualTestContext| {
            let all = shown(cx);
            assert!(all.iter().any(|line| line.contains(text)), "{text}: {all:?}");
        };
        has("What you resolved so far is lost.", cx);
        assert!(!shown(cx).iter().any(|line| line.contains("7 days")));
        cx.simulate_keystrokes("escape");
        std::fs::write(at("b.txt"), "a day of work\n").unwrap();
        std::fs::write(at("new.txt"), "new\n").unwrap();
        git(shop, &["add", "b.txt", "new.txt"]);
        look_again(&view, cx);
        click("button:git-abort", cx);
        has("b.txt and 1 more are not part of the merge", cx);
        cx.simulate_keystrokes("tab enter");
        draw(cx);
        assert_eq!(git(shop, &["status", "--porcelain"]), "");
        has("Aborted. Kept b.txt and 1 more", cx);
        click("git-offer", cx);
        assert_eq!(std::fs::read_to_string(at("b.txt")).unwrap(), "a day of work\n");
        assert_eq!(std::fs::read_to_string(at("new.txt")).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(at("a.txt")).unwrap(), "mine\n");
    }

    /// Commits at the remote that were changed here are overwritten only after a question, whose first
    /// answer is no.
    #[gpui::test]
    fn a_push_is_forced_after_a_question(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["checkout", "-q", "-b", "login"]);
        commit(shop, "a.txt", "b\n", "Login");
        git(shop, &["push", "-q", "-u", "origin", "main", "login"]);
        let before = head(shop);
        git(shop, &["commit", "-q", "--amend", "-m", "Sign in"]);
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(button(&view, cx), "Push and overwrite");
        // Merge, Rebase, Force push. The first two change files, so an agent at work asks.
        works_here(&view, shop, cx);
        let mine = head(shop);
        for row in ["menu-row-0", "menu-row-1"] {
            click("git-ways", cx);
            click(row, cx);
            assert_eq!(question(cx).as_deref(), Some("Pull now?"));
            cx.simulate_keystrokes("escape");
            draw(cx);
            assert_eq!((question(cx), head(shop)), (None, mine.clone()));
        }
        let there = || git(far, &["rev-parse", "login"]);
        click("git-next", cx);
        assert_eq!(question(cx).as_deref(), Some("Overwrite origin/login?"));
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!((question(cx), there()), (None, before));
        click("git-ways", cx);
        click("menu-row-2", cx);
        cx.simulate_keystrokes("tab enter");
        draw(cx);
        assert_eq!(there(), head(shop));
        assert_eq!(said(&view, cx).as_deref(), Some("origin/login is as it is here now"));
        assert_eq!(button(&view, cx), "Everything is pushed");
    }

    /// WHEN a push that only takes a commit away at the remote fails THEN why is said until both sides
    /// are the same: that nothing is left to push was so before.
    #[gpui::test]
    fn why_a_forced_push_failed_stays(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let all = &folders(&dir, ["shop", "far", "other"]);
        with_remote(all, cx);
        let [shop, far, _] = all;
        git(shop, &["checkout", "-q", "-b", "login"]);
        commit(shop, "a.txt", "b\n", "Login");
        git(shop, &["push", "-q", "-u", "origin", "main", "login"]);
        git(shop, &["reset", "-q", "--hard", "HEAD~1"]);
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(button(&view, cx), "Pull 1");
        click("git-more", cx);
        click("menu-row-3", cx);
        assert_eq!(question(cx).as_deref(), Some("Overwrite origin/login?"));
        let away = dir.path().join("away");
        std::fs::rename(far, &away).unwrap();
        cx.simulate_keystrokes("tab enter");
        draw(cx);
        let none = Some("The remote was not found");
        assert_eq!(said(&view, cx).as_deref(), none);
        look_again(&view, cx);
        assert_eq!(said(&view, cx).as_deref(), none);
        std::fs::rename(&away, far).unwrap();
        git(shop, &["push", "-q", "--force"]);
        look_again(&view, cx);
        assert_eq!((said(&view, cx), &*button(&view, cx)), (None, "Everything is pushed"));
    }

    /// The list makes a branch of a new name, switches to the one that is clicked, and gives the
    /// keyboard back.
    #[gpui::test]
    fn the_branch_list_makes_switches_and_deletes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        change(&view, cx, |ws, window, cx| ws.keys_to_panes(window, cx));
        let on = || git(shop, &["branch", "--show-current"]);
        let pane_has_keys = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.update(|window, cx| {
                view.read(cx).panes[&1].view.read(cx).focus_handle().is_focused(window)
            })
        };
        click("git-branch", cx);
        cx.simulate_input("fix/login");
        cx.simulate_keystrokes("enter");
        assert!(pane_has_keys(cx));
        assert_eq!(on(), "fix/login");
        // A second press on the name closes it, and so does Esc.
        for close in [None, Some("escape")] {
            click("git-branch", cx);
            assert!(cx.debug_bounds("git-branches").is_some());
            match close {
                Some(key) => cx.simulate_keystrokes(key),
                None => click("git-branch", cx),
            }
            assert!(pane_has_keys(cx));
            assert!(cx.debug_bounds("git-branches").is_none());
        }
        change(&view, cx, |ws, window, cx| ws.switch_branch(&SwitchBranch, window, cx));
        draw(cx);
        click("git-branch-refs/heads/main", cx);
        assert_eq!(on(), "main");
        click("git-branch", cx);
        let row = cx.debug_bounds("git-branch-refs/heads/fix/login").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        draw(cx);
        click("menu-row-0", cx);
        assert_eq!(git(shop, &["branch", "--format=%(refname:short)"]), "main");

        // The menu key opens the menu of the row the arrows are at.
        git(shop, &["branch", "old"]);
        click("git-branch", cx);
        cx.simulate_input("old");
        cx.simulate_keystrokes("shift-f10");
        menu_at("git-branch-refs/heads/old", cx);
        click("menu-row-0", cx);
        assert_eq!(git(shop, &["branch", "--format=%(refname:short)"]), "main");
    }

    /// Esc in the branch list gives the keyboard back to the diff over the panes, which stays in
    /// front, and the next Esc closes it.
    #[gpui::test]
    fn the_branch_list_leaves_an_open_diff_in_front(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "a\nb\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt"]);
        click("git-row-a.txt", cx);
        let in_front = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.update(|_, cx| view.read(cx).side.front().is_some())
        };
        assert!(in_front(cx));
        click("git-branch", cx);
        assert!(cx.debug_bounds("git-branches").is_some());
        cx.simulate_keystrokes("escape");
        assert!(in_front(cx));
        assert!(cx.debug_bounds("git-branches").is_none());
        cx.simulate_keystrokes("escape");
        assert!(!in_front(cx));
    }

    /// A switch changes the files under an agent at work, and leaves commits no branch has: both only
    /// after a question.
    #[gpui::test]
    fn a_switch_asks_while_an_agent_works_and_before_commits_are_lost(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        git(shop, &["branch", "login"]);
        let (view, cx) = tabs_in(&[shop], cx);
        draw(cx);
        let on = || git(shop, &["branch", "--show-current"]);
        let pick = |branch: &'static str, cx: &mut VisualTestContext| {
            click("git-branch", cx);
            click(branch, cx);
        };
        let (main, login) = ("git-branch-refs/heads/main", "git-branch-refs/heads/login");
        // The end of the pane's own program would end the state too.
        wait_until_ended(&view, cx);
        set_status(&view, 1, Status::Working, cx);
        // At work in another repository, then here: once git told so, and before it did.
        pick(login, cx);
        assert_eq!((question(cx), on().as_str()), (None, "login"));
        pick(main, cx);
        change(&view, cx, |ws, _, cx| ws.pane_reported_cwd(1, Path::new(shop), cx));
        draw(cx);
        for told in [true, false] {
            if !told {
                change(&view, cx, |ws, _, _| ws.panes.get_mut(&1).unwrap().git.root = None);
            }
            assert_eq!(cx.update(|_, cx| view.read(cx).panes[&1].git.root().is_some()), told);
            pick(login, cx);
            assert_eq!(question(cx).as_deref(), Some("Switch the branch?"));
            cx.simulate_keystrokes("escape");
            draw(cx);
            assert_eq!((question(cx), on().as_str()), (None, "main"));
        }
        pick(login, cx);
        click("button:dialog-choice-1", cx);
        assert_eq!((question(cx), on().as_str()), (None, "login"));
        set_status(&view, 1, Status::Idle, cx);
        pick(main, cx);
        assert_eq!((question(cx), on().as_str()), (None, "main"));

        git(shop, &["checkout", "-q", "--detach"]);
        commit(shop, "a.txt", "b\n", "On no branch");
        let adrift = head(shop);
        look_again(&view, cx);
        pick(main, cx);
        assert_eq!(question(cx).as_deref(), Some("These commits are on no branch"));
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!((question(cx), head(shop)), (None, adrift.clone()));
        pick(main, cx);
        click("button:dialog-choice-1", cx);
        assert_eq!((question(cx), on().as_str()), (None, "main"));
        assert_ne!(head(shop), adrift);
    }

    /// The agent of the first pane works in `folder`, as git told.
    fn works_here(view: &Entity<Workspace>, folder: &str, cx: &mut VisualTestContext) {
        // The end of the pane's own program would end the state too.
        wait_until_ended(view, cx);
        set_status(view, 1, Status::Working, cx);
        change(view, cx, |ws, _, cx| ws.pane_reported_cwd(1, Path::new(folder), cx));
        draw(cx);
    }

    /// Everything is put aside with one item and comes back with another, and a dropped one with the
    /// message's Undo. Under an agent at work both only after a question.
    #[gpui::test]
    fn changes_are_stashed_and_come_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "mine\n").unwrap();
        std::fs::write(PathBuf::from(shop).join("new.txt"), "new\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        let changed = ["Files", "a.txt", "new.txt"];
        assert_eq!(says(&view, cx), changed);
        // Change last commit, a line, Put aside, Bring back.
        let stash = |cx: &mut VisualTestContext| {
            click("git-more", cx);
            click("menu-row-2", cx);
            assert_eq!(says(&view, cx), Vec::<String>::new());
        };
        let stashes = |cx: &mut VisualTestContext| {
            click("git-more", cx);
            hover("menu-row-3", cx);
            cx.executor().advance_clock(Duration::from_secs(1));
            draw(cx);
        };
        stash(cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Put aside for later"));
        click("git-offer", cx);
        assert_eq!(said(&view, cx).as_deref(), Some("Brought back"));
        assert_eq!(says(&view, cx), changed);
        // A click shows what is in it, and a button there brings it back.
        stash(cx);
        stashes(cx);
        click("submenu-row-0", cx);
        let aside = ["# a.txt", "@Line 1", "-a", "+mine", "# new.txt", "+new"].map(str::to_owned);
        assert_eq!(diff(&view, cx), Some(aside.to_vec()));
        assert_eq!(says(&view, cx), Vec::<String>::new(), "it is still put aside");
        assert!(cx.debug_bounds("diff-gutter-2").is_none(), "what is put aside takes no notes");
        click("button:whole-bring-back", cx);
        assert_eq!((says(&view, cx), diff(&view, cx)), (changed.map(str::to_owned).into(), None));
        assert_eq!(git(shop, &["stash", "list"]), "");
        stash(cx);
        stashes(cx);
        hover("submenu-row-0", cx);
        click("submenu-remove-0", cx);
        assert_eq!(git(shop, &["stash", "list"]), "");
        click("git-offer", cx);
        let listed = "stash@{0}: On main: a.txt and 1 more";
        assert_eq!(git(shop, &["stash", "list"]), listed);
        works_here(&view, shop, cx);
        let asked = |title: &str, yes: &'static str, cx: &mut VisualTestContext| {
            assert_eq!(question(cx).as_deref(), Some(title));
            match yes {
                "" => cx.simulate_keystrokes("escape"),
                yes => click(yes, cx),
            }
        };
        stashes(cx);
        click("submenu-row-0", cx);
        click("button:whole-bring-back", cx);
        let back = "Bring the changes back?";
        asked(back, "", cx);
        assert_eq!((says(&view, cx), git(shop, &["stash", "list"])), (Vec::new(), listed.into()));
        click("button:whole-bring-back", cx);
        asked(back, "button:dialog-choice-1", cx);
        assert_eq!(says(&view, cx), changed);
        click("git-more", cx);
        click("menu-row-2", cx);
        asked("Put the changes aside?", "", cx);
        assert_eq!(says(&view, cx), changed);
    }

    /// WHEN the last commit is undone while an agent works in the checkout THEN the question names
    /// that and stands in the panel, and a no keeps the commit. WHEN the panel is shut THEN a
    /// question of it is the window's.
    #[gpui::test]
    fn undo_asks_in_the_panel_while_an_agent_works(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n")], cx);
        commit(shop, "a.txt", "b\n", "Login");
        let (view, cx) = tabs_in(&[shop], cx);
        works_here(&view, shop, cx);
        let before = head(shop);
        click("git-undo-commit", cx);
        assert_eq!(question(cx).as_deref(), Some("Undo the last commit?"));
        let body = overlay(|host, cx| host.top_dialog_body(cx).map(|body| body.to_string()), cx);
        assert_eq!(body.as_deref(), Some("Its changes stay. An agent is working here."));
        let within = cx.debug_bounds("dialog-within").expect("in the middle of the window");
        let undo = cx.debug_bounds("git-undo-commit").unwrap();
        assert!(within.contains(&undo.center()), "elsewhere: {within:?} {undo:?}");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!((question(cx), head(shop)), (None, before.clone()));
        click("git-undo-commit", cx);
        click("button:dialog-choice-1", cx);
        assert_ne!(head(shop), before);
        change(&view, cx, |ws, window, cx| {
            ws.toggle_side_panel(&crate::workspace::ToggleSidePanel, window, cx)
        });
        change(&view, cx, |ws, window, cx| ws.git_pull(&GitPull, window, cx));
        assert!(cx.debug_bounds("dialog-within").is_none(), "in a panel that is shut");
    }

    /// Claude sits at its empty prompt in pane 1, and what was typed there so far is forgotten.
    fn claude_waits(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        use crate::workspace::pulse::tests::set_info;
        use trunkr_pulse::{Key, PulseInfo};
        let rule = "\u{2500}".repeat(12);
        let screen =
            format!("\x1b[?2004h\x1b[2J\x1b[H\u{25cf} ok\r\n\r\n{rule}\r\n\u{276f} \r\n{rule}");
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.read(cx);
            pane.feed_output(screen.as_bytes());
            pane.take_sent();
        });
        let status = Status::Idle;
        set_info(view, 1, PulseInfo { status, key: Some(Key::Ready), ..Default::default() }, cx);
        draw(cx);
    }

    /// What Claude got in pane 1, with the Enter after it.
    fn claude_got(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let got = cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent());
        got.replace("\x1b[200~", "").replace("\x1b[201~", "").replace('\r', "\n")
    }

    fn notes(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let panel = view.read(cx).git_panel.clone().unwrap();
            panel.update(cx, |panel, cx| panel.notes_say(cx))
        })
    }

    /// Lines are picked in the gutter and get a note, which follows them while the file changes, is
    /// listed over all files, and goes to the agent of the checkout.
    #[gpui::test]
    fn a_note_on_lines_reaches_the_agent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "b\n")], cx);
        let write = |name: &str, text: &str| {
            std::fs::write(PathBuf::from(shop).join(name), text).unwrap();
        };
        write("a.txt", "one\n2\n3\n");
        write("b.txt", "b\nc\n");
        let (view, cx) = tabs_in(&[shop], cx);
        wait_until_ended(&view, cx);
        assert_eq!(says(&view, cx), ["Files", "a.txt", "b.txt"]);
        click("git-row-a.txt", cx);
        let rows = ["@Line 1", " one", "-two", "-three", "+2", "+3"].map(str::to_owned);
        assert_eq!(diff(&view, cx), Some(rows.to_vec()));
        assert!(cx.debug_bounds("button:notes-list").is_none(), "there are none yet");

        // Esc drops what was typed, and the document stays.
        click("diff-gutter-1", cx);
        cx.simulate_input("nothing");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("diff-card").is_none());
        assert!(diff(&view, cx).is_some());
        assert_eq!(notes(&view, cx), Vec::<String>::new());

        // One over two lines, one on a line that is gone.
        let at = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center()
        };
        let (from, to) = (at("diff-gutter-4", cx), at("diff-gutter-5", cx));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        draw(cx);
        cx.simulate_input("Say it in words");
        cx.simulate_keystrokes(ENTER);
        draw(cx);
        assert!(cx.debug_bounds("diff-card").is_none());
        assert!(cx.debug_bounds("diff-dot-5").is_some());
        click("diff-gutter-2", cx);
        cx.simulate_input("Keep it?");
        // On to the next file without a save: what was typed is a note.
        click("diff-next-file", cx);
        assert_eq!(notes(&view, cx), ["a.txt:2-3 Say it in words", "a.txt:2 Keep it?"]);

        // The agent goes on writing: one note moves, the other's line is back as it was.
        write("a.txt", "zero\none\ntwo\n2\n3\n");
        look_again(&view, cx);
        click("button:notes-list", cx);
        assert_eq!(notes(&view, cx), ["a.txt:4-5 Say it in words", "a.txt:2 Keep it?"]);
        // By their lines: the second one is the first.
        click("menu-row-1", cx);
        assert_eq!(diff(&view, cx).unwrap()[1], "+zero");
        assert!(cx.debug_bounds("diff-card").is_some(), "its card is open");
        click("button:note-delete", cx);
        assert_eq!(notes(&view, cx), ["a.txt:2 Keep it?"]);

        // Nobody there to send it to; the clipboard always takes it.
        click("button:notes-send", cx);
        assert_eq!(notes(&view, cx), ["a.txt:2 Keep it?"]);
        click("button:notes-copy", cx);
        let copied = cx.update(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap());
        assert!(copied.ends_with("a.txt:2 (removed line)\n> two\nKeep it?"), "{copied}");
        claude_waits(&view, cx);
        click("button:notes-send", cx);
        assert_eq!(claude_got(&view, cx), format!("{copied}\n"));
        assert_eq!(notes(&view, cx), ["a.txt:2 Keep it? (sent)"]);
        // It was sent: no question.
        click("button:notes-clear", cx);
        assert_eq!(notes(&view, cx), Vec::<String>::new());
        draw(cx);
        assert!(cx.debug_bounds("button:notes-list").is_none());
    }

    /// What was typed on a diff's lines stays when the app quits, however long it is.
    #[gpui::test]
    fn a_note_that_is_being_written_stays_when_the_app_quits(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "one\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "2\n").unwrap();
        let (view, cx) = tabs_in(&[shop], cx);
        wait_until_ended(&view, cx);
        draw(cx);
        click("git-row-a.txt", cx);
        click("diff-gutter-1", cx);
        let text = "Why? ".repeat(500) + "End";
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" });
        assert_eq!(notes(&view, cx), Vec::<String>::new());
        change(&view, cx, |ws, _, cx| ws.flush(cx));
        let [note] = &notes(&view, cx)[..] else { panic!("not one note") };
        assert!(note.ends_with(&text), "{note}");
        // It is too long to be sent, and says so.
        claude_waits(&view, cx);
        click("button:notes-send", cx);
        assert_eq!(claude_got(&view, cx), "");
        let flash = overlay(|host, _| host.last_flash(), cx).unwrap();
        assert_eq!(flash, "Shorten the note that is too long first");
    }

    /// What was written for a commit is in its field again after a restart, until it is made or its
    /// checkout is gone. What the app put in itself is not kept.
    #[gpui::test]
    fn a_commit_message_stays_when_the_app_ends(cx: &mut TestAppContext) {
        let (dir, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "one\n")], cx);
        std::fs::write(PathBuf::from(shop).join("a.txt"), "2\n").unwrap();
        git(shop, &["add", "a.txt"]);
        let kept =
            || std::fs::read_to_string(data.path().join("git-drafts.json")).unwrap_or_default();
        let (view, cx1) = started(data.path(), shop, cx);
        change(&view, cx1, |ws, _, cx| ws.flush(cx));
        assert_eq!(kept(), "", "nothing was written");
        change(&view, cx1, |ws, window, cx| ws.write_commit(&WriteCommit, window, cx));
        draw(cx1);
        cx1.simulate_input("Fix the login");
        change(&view, cx1, |ws, _, cx| ws.flush(cx));
        assert!(kept().contains("Fix the login"), "{}", kept());

        let (view, cx2) = started(data.path(), shop, cx);
        change(&view, cx2, |ws, window, cx| ws.write_commit(&WriteCommit, window, cx));
        draw(cx2);
        cx2.simulate_keystrokes(ENTER);
        cx2.run_until_parked();
        assert_eq!(git(shop, &["log", "-1", "--format=%s"]), "Fix the login");
        change(&view, cx2, |ws, _, cx| ws.flush(cx));
        assert!(!kept().contains("Fix the login"), "it was made: {}", kept());

        // An amend shows the last message, which is git's to keep.
        std::fs::write(PathBuf::from(shop).join("a.txt"), "3\n").unwrap();
        look_again(&view, cx2);
        click("git-more", cx2);
        click("menu-row-0", cx2);
        change(&view, cx2, |ws, _, cx| ws.flush(cx));
        assert!(!kept().contains("Fix the login"), "the app's own text: {}", kept());
        cx2.simulate_input("More");
        change(&view, cx2, |ws, _, cx| ws.flush(cx));
        assert!(kept().contains("More"), "{}", kept());
        // Another checkout may get the folder of this one.
        let panel = cx2.update(|_, cx| view.read(cx).git_panel.clone().unwrap());
        cx2.update(|_, cx| panel.update(cx, |panel, cx| panel.forget_drafts(shop, cx)));
        change(&view, cx2, |ws, _, cx| ws.flush(cx));
        assert!(!kept().contains("More"), "{}", kept());
    }

    /// The agent is asked to resolve what is in conflict, by name.
    #[gpui::test]
    fn an_agent_is_asked_about_conflicts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [shop] = &folders(&dir, ["shop"]);
        real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
        git(shop, &["checkout", "-qb", "other"]);
        commit(shop, "a.txt", "theirs\n", "Theirs");
        git(shop, &["checkout", "-q", "main"]);
        commit(shop, "a.txt", "mine\n", "Mine");
        let mut merge = std::process::Command::new("git");
        merge.args(["merge", "-q", "other"]).current_dir(shop);
        assert!(!merge.output().unwrap().status.success());
        let (view, cx) = tabs_in(&[shop], cx);
        wait_until_ended(&view, cx);
        assert_eq!(says(&view, cx), ["Conflicts 1", "a.txt"]);
        claude_waits(&view, cx);
        click("button:git-ask-agent", cx);
        let asked = "Resolve the merge conflicts in: a.txt. Do not commit.\n";
        assert_eq!(claude_got(&view, cx), asked);
    }

    fn ask(pane: PaneId, cwd: &str) -> Ask {
        Ask { pane, cwd: cwd.into(), reported: false, root: None, last: None }
    }

    fn count(calls: &Calls, what: &str) -> usize {
        calls.lock().unwrap().iter().filter(|line| line.contains(what)).count()
    }

    #[test]
    fn a_changed_file_is_named_from_the_folder_files_shows() {
        let rel = |folder: &str| below("/work/shop", "api/src/net.rs", folder);
        assert_eq!(rel("/work/shop").as_deref(), Some("api/src/net.rs"));
        assert_eq!(rel("/work/shop/api/").as_deref(), Some("src/net.rs"));
        assert_eq!((rel("/work/shop/ap"), rel("/work/shop/web")), (None, None));
        if cfg!(windows) {
            let rel = below("C:/Work/Shop", "a.rs", "c:\\work\\shop");
            assert_eq!(rel.as_deref(), Some("a.rs"));
        }
    }

    #[test]
    fn one_status_per_repository_and_none_outside_one() {
        let calls = Calls::default();
        let git = fake(&["/repo"], calls.clone());
        let answers = probe(&git, vec![ask(1, "/repo/a"), ask(2, "/repo/b"), ask(3, "/tmp")]);
        assert_eq!(answers[0].root, Ok("/repo".into()));
        let Some(GitStatus::Repo(status)) = &answers[1].status else { panic!("no status") };
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!((&answers[2].root, &answers[2].status), (&Err(NoRoot::NotRepo), &None));
        assert_eq!(count(&calls, "rev-parse"), 3);
        assert_eq!(count(&calls, " status "), 1);
    }

    #[test]
    fn a_round_runs_its_statuses_side_by_side_four_at_most() {
        // Five repositories. Each status waits for five to run at once, 1 s at most, and notes
        // how many ran when it went on: one after the other that is 1, without a cap 5.
        let running = Arc::new((Mutex::new(0usize), std::sync::Condvar::new()));
        let at_once = Arc::new(Mutex::new(Vec::new()));
        let noted = at_once.clone();
        let run = Box::new(move |call: &Call| {
            let stdout = if call.args[2] == "rev-parse" {
                format!("{}\ntrue\n", call.cwd)
            } else {
                let (count, cv) = &*running;
                let mut n = count.lock().unwrap();
                *n += 1;
                cv.notify_all();
                let wait = Duration::from_secs(1);
                let (mut n, _) = cv.wait_timeout_while(n, wait, |n| *n < 5).unwrap();
                noted.lock().unwrap().push(*n);
                *n -= 1;
                "# branch.oid a\0# branch.head main\0".to_owned()
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        for i in 1..=5 {
            store.trust(&format!("/repo-{i}"));
        }
        let asks = (1..=5).map(|i| ask(i, &format!("/repo-{i}"))).collect();
        let answers = probe(&Git::new(run, store), asks);
        assert!(answers.iter().all(|a| matches!(a.status, Some(GitStatus::Repo(_)))));
        let most = at_once.lock().unwrap().iter().copied().max();
        assert_eq!(most, Some(AT_ONCE), "one after the other, or all at once");
    }

    #[test]
    fn a_verdict_is_not_probed_again_but_a_timeout_is() {
        let calls = Calls::default();
        let git = fake(&["/repo"], calls.clone());
        let settled = Ask { root: Some(Ok("/repo".into())), ..ask(1, "/repo/a") };
        let not_repo = Ask { root: Some(Err(NoRoot::NotRepo)), ..ask(2, "/tmp") };
        let unknown = Ask { root: Some(Err(NoRoot::Unknown)), ..ask(3, "/repo/c") };
        let answers = probe(&git, vec![settled, not_repo, unknown]);
        assert_eq!(count(&calls, "rev-parse"), 1);
        assert_eq!(answers[2].root, Ok("/repo".into()));
    }

    #[test]
    fn an_untrusted_repository_asks_for_trust_and_runs_only_the_probe() {
        let calls = Calls::default();
        let git = fake(&[], calls.clone());
        let answers = probe(&git, vec![ask(1, "/repo/a")]);
        assert_eq!(answers[0].status, Some(GitStatus::Untrusted { root: "/repo".into() }));
        let probe_only = "/repo/a: rev-parse --show-toplevel --is-inside-work-tree";
        assert_eq!(*calls.lock().unwrap(), [probe_only]);
    }

    fn answer(cwd: &str, reported: bool, root: &str) -> Answer {
        let status = Some(GitStatus::Untrusted { root: root.into() });
        Answer { pane: 1, cwd: cwd.into(), reported, root: Ok(root.into()), status }
    }

    #[test]
    fn git_asks_in_the_reported_folder_and_the_answer_lands_only_there() {
        let start = Path::new("/home/me/app");
        let mut git = PaneGit::default();
        assert_eq!(git.folder(start), ("/home/me/app".into(), false));
        git.reported = Some("/tmp/x".into());
        assert_eq!(git.folder(start), ("/tmp/x".into(), true));
        // An answer about the start folder, which the pane left meanwhile: only its root is kept.
        assert!(!take_answer(&mut git, start, answer("/home/me/app", false, "/home/me/app")));
        assert_eq!((git.root(), git.spawn_root.as_deref()), (None, Some("/home/me/app")));
        assert!(take_answer(&mut git, start, answer("/tmp/x", true, "/tmp/x")));
        assert_eq!(git.root(), Some("/tmp/x"));
        // A reported folder's root never becomes the start folder's.
        assert_eq!(git.spawn_root.as_deref(), Some("/home/me/app"));
    }

    #[test]
    fn a_root_reached_only_through_a_report_is_a_reported_one() {
        let at = |reported: Option<&str>, spawn_root: Option<&str>, root: &str| {
            let git = PaneGit {
                reported: reported.map(PathBuf::from),
                agent: None,
                spawn_root: spawn_root.map(String::from),
                root: Some(Ok(root.into())),
                status: None,
            };
            git.only_reported(root)
        };
        // The start folder's own repository, also after a `cd` around inside it.
        assert!(!at(None, Some("/repo"), "/repo"));
        assert!(!at(Some("/repo/src"), Some("/repo"), "/repo"));
        // Another repository, or one before the start folder's probe answered.
        assert!(at(Some("/evil"), Some("/repo"), "/evil"));
        assert!(at(Some("/repo/src"), None, "/repo"));
    }

    #[test]
    fn the_start_folder_is_told_by_its_name_without_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Work");
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(dir.path().join("x")).unwrap();
        // A shell that reports its start folder at every prompt has reported nothing.
        assert_eq!(reported_folder(&path, &path), None);
        assert_eq!(reported_folder(&path, &dir.path().join("Work").join("")), None);
        if cfg!(windows) {
            let shouted = path.to_string_lossy().replace('\\', "/").to_uppercase();
            assert_eq!(reported_folder(&path, Path::new(&shouted)), None);
        }
        let other = dir.path().join("x");
        assert_eq!(reported_folder(&path, &other), Some(other));
        // The same folder only once resolved: the UI thread does not ask the disk (a dead share
        // would block it), so this one reads as reported.
        let around = dir.path().join("x").join("..").join("Work");
        assert_eq!(reported_folder(&path, &around), Some(around));
    }
}
