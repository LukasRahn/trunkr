//! The git badge in a pane's header and its menus (Electron's `renderGit` in `terminal-pane.ts`
//! and `pane-git-menu.ts`): the branch tag after the pane's name, asked again every 10 s, and the
//! menu a press on it opens. Every git call goes through [`Git`] on a background thread; in a
//! repository the user has not trusted, the tag asks for that and nothing but the root probe runs.
//! The badge follows the folder the shell reports after a `cd` (OSC 7); a repository a pane
//! reached only that way is trusted after a confirm that names it, not on one click (#1139).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, MouseButton, MouseDownEvent, Pixels, Point, Task, Window, div,
    prelude::*, px,
};
use manifold_config::paths::TRUST_FILE;
use manifold_config::repair::Platform;
use manifold_core::chrome::ChromeTheme;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::git_names::{validate_branch_name, worktree_slug};
use manifold_core::home::same_path;
use manifold_core::layout::{Dir, PaneId};
use manifold_core::names::pick_name;
use manifold_core::shell::PaneLaunch;
use manifold_git::service::{Git, NoRoot, PaneRoot, Trust, run_git};
use manifold_git::status::{GitStatus, RepoStatus, badge_text, menu_head, status_detail, tag_text};
use manifold_git::trust::TrustStore;
use manifold_ui::{
    CheckText, MenuFamily, MenuItem, PromptOptions, Tip, confirm, hsla, open_dropdown, prompt,
    toast, toast_refused,
};

use super::Workspace;
use super::card::{ASKING_GIVES_WAY, GIT_GIVES_WAY, header_group, header_part};
use crate::icons::{self, icon};
use crate::name_seed;

/// How often every pane's repository is asked again (Electron's poll of the focused window).
const POLL: Duration = Duration::from_secs(10);

/// What the badge knows about one pane, whose folder decides the repository: the one its shell
/// reported last, else its start folder.
#[derive(Default)]
pub(super) struct PaneGit {
    /// The folder the shell reported (OSC 7), unless that is the start folder: then `None`, so a
    /// shell that reports at every prompt does not make the folder the user opened a reported one.
    reported: Option<PathBuf>,
    /// The root the start folder resolved to (Electron's `spawnRoot`): a report that leads back
    /// into it needs no confirm to trust it.
    spawn_root: Option<String>,
    /// The repository root once the probe answered. A verdict stays; only `Unknown` (git did not
    /// answer in time) is asked again.
    root: Option<Result<String, NoRoot>>,
    status: Option<GitStatus>,
}

impl PaneGit {
    /// The branch the badge shows, once the status came in (`None`: no repository, a detached
    /// head, or not asked yet).
    pub(super) fn branch(&self) -> Option<&str> {
        match &self.status {
            Some(GitStatus::Repo(s)) => s.branch.as_deref(),
            _ => None,
        }
    }

    /// The pane's repository root, once the probe found one.
    pub(super) fn root(&self) -> Option<&str> {
        self.root.as_ref()?.as_deref().ok()
    }

    /// The folder the shell reported, when it is not the start folder.
    pub(super) fn reported(&self) -> Option<&Path> {
        self.reported.as_deref()
    }

    /// Where git asks for this pane, and whether that folder came from the shell's output.
    fn folder(&self, start: &Path) -> (String, bool) {
        match &self.reported {
            Some(dir) => (dir.to_string_lossy().into_owned(), true),
            None => (start.to_string_lossy().into_owned(), false),
        }
    }

    /// The pane's repository root, and whether the pane reached it only through a folder its shell
    /// reported (Electron's `reported`: a root other than the start folder's). The start folder is
    /// probed as the pane opens; until that answered (or when it timed out), any reported root
    /// counts as reported: one question too many, never one too few.
    pub(super) fn pane_root(&self) -> Option<PaneRoot> {
        let root = self.root.as_ref()?.as_ref().ok()?.clone();
        let reported = self.reported.is_some() && self.spawn_root.as_ref() != Some(&root);
        Some(PaneRoot { root, reported })
    }
}

/// What a shell's report of `dir` makes the pane's reported folder (Electron's `setCwd`): none when
/// it is the start folder as the filesystem compares names. Not resolved on disk: this runs on the
/// UI thread at every `cd`, and resolving a folder on a dead network share blocks for its timeout.
/// Another spelling (a link, `..`) reads as reported; its root still is the start folder's.
fn reported_folder(start: &Path, dir: &Path) -> Option<PathBuf> {
    let same = same_path(&start.to_string_lossy(), &dir.to_string_lossy(), cfg!(windows));
    (!same).then(|| dir.to_path_buf())
}

struct GitService(Arc<Git>);

impl gpui::Global for GitService {}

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

/// One pane as a poll round sees it.
struct Ask {
    pane: PaneId,
    cwd: String,
    /// `cwd` is a folder the shell reported.
    reported: bool,
    root: Option<Result<String, NoRoot>>,
    last: Option<GitStatus>,
}

/// What a poll round found for one pane: its root (or why it has none) and the badge's status,
/// with the folder it asked about.
#[derive(Debug, PartialEq)]
struct Answer {
    pane: PaneId,
    cwd: String,
    reported: bool,
    root: Result<String, NoRoot>,
    status: Option<GitStatus>,
}

/// How many repositories' `git status` a poll round runs at once: each one walks a whole tree, and
/// an 8-lane launch in a big repository is 8 of them.
const AT_ONCE: usize = 4;

/// One poll round, off the main thread: the root of each pane without a verdict yet (the probe,
/// the one call before trust), then one `git status` per repository, however many panes sit in it.
/// The statuses run [`AT_ONCE`] at a time, one thread each: a slow repository (its status may take
/// 20 s) must not hold up every other badge, which show when the round ends.
fn probe(git: &Git, asks: Vec<Ask>) -> Vec<Answer> {
    let roots: Vec<Result<String, NoRoot>> = asks
        .iter()
        .map(|ask| match &ask.root {
            Some(root) if *root != Err(NoRoot::Unknown) => root.clone(),
            _ => git.resolve_root(&ask.cwd),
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

/// Takes `answer` into the pane's badge state; whether the badge changed. What the start folder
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
fn branch_check() -> CheckText {
    Rc::new(|name: &str| validate_branch_name(name).map_or(Ok(()), |why| Err(why.into())))
}

/// What a menu entry asks of the workspace.
#[derive(Clone, Copy)]
enum Job {
    Pull,
    NewPane,
    NewTab,
    Lanes,
    CompareLanes,
    Manage,
    Refresh,
}

// The active pane's git menu, and its "Trust this folder", without a mouse, for screenshots
// (`--actions workspace::OpenGitMenu`, `workspace::TrustRepoHere`). Debug builds only.
#[cfg(debug_assertions)]
gpui::actions!(workspace, [OpenGitMenu, TrustRepoHere]);

impl Workspace {
    #[cfg(debug_assertions)]
    pub(super) fn open_git_menu_here(
        &mut self,
        _: &OpenGitMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = window.viewport_size();
        let at = gpui::point(size.width / 2.0, size.height / 4.0);
        self.open_git_menu(self.active, at, window, cx);
    }

    #[cfg(debug_assertions)]
    pub(super) fn trust_repo_here(
        &mut self,
        _: &TrustRepoHere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.panes.get(&self.active);
        let Some(at) = pane.and_then(|p| p.git.pane_root()) else { return };
        self.trust_repo(self.active, &at.root, None, window, cx);
    }

    /// Asks every pane's repository now, and [`POLL`] after each round has answered: slow repos
    /// never get a second round of git on top of the first.
    pub(super) fn start_git_poll(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(round) = this.update(cx, |ws, cx| ws.refresh_panes(None, cx)) {
                round.await;
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    /// Asks git about every pane in the background and shows what it answers.
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.refresh_panes(None, cx).detach();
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
            // An SSH pane's folder is on this machine, its shell is not: no badge.
            .filter(|(_, p)| p.launch.ssh.is_none())
            .map(|(&pane, p)| {
                let (cwd, reported) = p.git.folder(&p.cwd);
                Ask { pane, cwd, reported, root: p.git.root.clone(), last: p.git.status.clone() }
            })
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
                for answer in answers {
                    // Closed or restarted while git worked.
                    let Some(p) = ws.panes.get_mut(&answer.pane) else { continue };
                    if asked.get(&answer.pane) != Some(&p.started) {
                        continue;
                    }
                    changed |= take_answer(&mut p.git, &p.cwd, answer);
                }
                if changed {
                    cx.notify();
                }
            });
        })
    }

    /// The folder terminal pane `pane` is in: the one its shell last reported, else where it
    /// started.
    pub(super) fn pane_folder(&self, pane: PaneId) -> Option<PathBuf> {
        let p = self.panes.get(&pane)?;
        Some(p.git.reported.clone().unwrap_or_else(|| p.cwd.clone()))
    }

    /// The shell of `pane` reported folder `dir` (Electron's `ptyReportCwd`, then `unwatch` and
    /// `watch`): the badge asks there now. Its menu offers nothing until git answered.
    pub(super) fn pane_reported_cwd(&mut self, pane: PaneId, dir: &Path, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        // The report of an SSH pane's shell names no folder of this machine's badge.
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
    }

    /// `work` with the git service on a background thread, then `done` with its answer here.
    pub(super) fn in_background<T: Send + 'static>(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Git) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let git = service(cx);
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

    /// The branch tag after the pane's name (`.pane-git` in `.pane-git-box`): the badge, or "Trust
    /// repo?" in a repository not trusted yet, in the danger colour while it asks for something,
    /// and then it outlasts the name. A press opens the menu and never starts a header drag.
    /// Nothing outside a repository.
    pub(super) fn render_git_tag(
        &self,
        pane: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let git = &self.panes.get(&pane)?.git;
        let (text, tip, loud) = match git.status.as_ref()? {
            GitStatus::Untrusted { root } => (
                "Trust repo?".to_owned(),
                // The path as screenshot mode shows one (#762, #944).
                match super::screenshot::shown_path(root, cx) {
                    Some(root) => format!("Git is off here until you trust this folder: {root}"),
                    None => "Git is off here until you trust this folder".to_owned(),
                },
                true,
            ),
            GitStatus::Repo(s) => {
                let detail = status_detail(s).join(" · ");
                let folder = if git.reported.is_some() {
                    "the folder this pane reported"
                } else {
                    "this pane's start folder"
                };
                let tip = format!("{detail} · reflects {folder}");
                (tag_text(&badge_text(s)), tip, s.conflicts > 0)
            }
            GitStatus::NotRepo | GitStatus::NoGit => return None,
        };
        let colour = if loud { t.danger } else { t.text_dim };
        let hover = if loud { t.danger } else { t.text };
        let tag = div()
            .id(("git", pane))
            .group("git-tag")
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Left))
            .flex()
            .items_center()
            .h(px(frame.header_h - 12.0))
            .px(px(6.0))
            .rounded(manifold_ui::rpx(5.0))
            .bg(hsla(t.hover))
            .hover(|s| s.bg(hsla(t.bg_active)).text_color(hsla(hover)))
            .text_size(px(frame.status_font))
            .text_color(hsla(colour))
            .whitespace_nowrap()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    ws.press_tag(pane, event.position, Self::open_git_menu, window, cx);
                }),
            )
            .child(
                icon(icons::BRANCH, 12.0)
                    .text_color(hsla(colour))
                    .group_hover("git-tag", |s| s.text_color(hsla(hover))),
            )
            .child(div().ml(px(4.0)).child(text));
        let gives_way = if loud { ASKING_GIVES_WAY } else { GIT_GIVES_WAY };
        let tag = header_part(frame).child(Tip::new(("git-tip", pane), tip, tag));
        Some(header_group(gives_way, frame).child(tag).into_any_element())
    }

    /// The badge's menu (`PaneGitMenu.show`): in a repository not trusted yet only the trust
    /// prompt, else the head, Switch branch and Pull, Worktrees and Refresh (#583).
    pub(super) fn open_git_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane) else { return };
        let items = match (&p.git.status, &p.git.root) {
            (Some(GitStatus::Untrusted { root }), _) => {
                let this = cx.entity().downgrade();
                let named = root.clone();
                vec![
                    MenuItem::Caption("Untrusted repository".into()),
                    MenuItem::Head(root.clone().into()),
                    MenuItem::Note("A repo can make git run its own commands.".into()),
                    MenuItem::Separator,
                    MenuItem::item("Trust this folder", move |window, cx| {
                        let _ = this.update(cx, |ws, cx| {
                            ws.trust_repo(pane, &named, None, window, cx);
                        });
                    }),
                ]
            }
            (Some(GitStatus::Repo(s)), Some(Ok(root))) => self.repo_menu(pane, root, s, cx),
            _ => return,
        };
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    fn repo_menu(
        &self,
        pane: PaneId,
        root: &str,
        s: &RepoStatus,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        let on = |job: Job| {
            let (this, root) = (this.clone(), root.to_owned());
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |ws, cx| ws.git_job(pane, &root, job, window, cx));
            }
        };
        // The head (#583): the branch, what changed and what it tracks; the badge's tooltip says
        // what each count means.
        let mut head = menu_head(s).into_iter();
        let mut items: Vec<MenuItem> =
            head.next().map(|h| MenuItem::Head(h.into())).into_iter().collect();
        items.extend(head.map(|line| MenuItem::Note(line.into())));
        let branches = {
            let (this, root, current) = (this.clone(), root.to_owned(), s.branch.clone());
            let list = MenuItem::submenu_lazy("Switch branch", move |list, window, cx| {
                let (asked, root, current) = (root.clone(), root.clone(), current.clone());
                let _ = this.update(cx, |ws, cx| {
                    ws.in_background(
                        window,
                        cx,
                        move |git| git.list_branches(&asked),
                        move |ws, branches, window, cx| match branches {
                            Ok(branches) => {
                                let items = ws.branch_items(root, branches, current, cx);
                                list.ready(items, window, cx)
                            }
                            Err(e) => list.failed(e, window, cx),
                        },
                    )
                });
            });
            // A ▸ row carries its current value on the right (#608); a detached HEAD has none.
            match &s.branch {
                Some(branch) => list.right(tag_text(branch)),
                None => list,
            }
        };
        items.extend([MenuItem::Separator, branches]);
        // Only with an upstream: without one a pull cannot work.
        if s.upstream.is_some() {
            let pull = MenuItem::item("Pull", on(Job::Pull));
            let behind = s.behind.filter(|&n| n > 0);
            items.push(match behind {
                Some(n) => pull.right(format!("\u{2193}{n}")),
                None => pull,
            });
        }
        items.extend([
            MenuItem::Separator,
            MenuItem::Caption("Worktrees".into()),
            MenuItem::item("New worktree pane", on(Job::NewPane)),
            MenuItem::item("New worktree tab", on(Job::NewTab)),
            MenuItem::item("Agent lanes…", on(Job::Lanes)),
            MenuItem::item("Compare lanes…", on(Job::CompareLanes)),
            MenuItem::item("Manage worktrees…", on(Job::Manage)),
            MenuItem::Separator,
            MenuItem::item("Refresh", on(Job::Refresh)),
        ]);
        items
    }

    fn git_job(
        &mut self,
        pane: PaneId,
        root: &str,
        job: Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = root.to_owned();
        match job {
            Job::Refresh => self.refresh_git(cx),
            Job::Pull => self.in_background(
                window,
                cx,
                move |git| git.pull(&root),
                |ws, pulled, window, cx| {
                    match pulled {
                        Ok(summary) => toast(window, cx, format!("Pull · {summary}")),
                        Err(e) => toast_refused(window, cx, format!("Pull failed · {e}")),
                    }
                    ws.refresh_git(cx);
                },
            ),
            Job::NewPane => self.new_worktree(pane, root, false, window, cx),
            Job::NewTab => self.new_worktree(pane, root, true, window, cx),
            Job::Lanes => self.open_lane_dialog(root, window, cx),
            Job::CompareLanes => self.open_lane_compare(root, window, cx),
            Job::Manage => self.manage_worktrees(root, window, cx),
        }
    }

    /// The user vouched for the pane's repository `named` (`trustRepo`), the one the menu showed:
    /// a `cd` since then trusts nothing. One the pane reached only through a folder its shell
    /// reported is asked about by name first; the yes trusts it only while it is still the pane's
    /// root (a report meanwhile makes it ask again).
    fn trust_repo(
        &mut self,
        pane: PaneId,
        named: &str,
        confirmed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const CHANGED: &str = "Trust: the folder changed. Try again";
        let at = self.panes.get(&pane).and_then(|p| p.git.pane_root());
        let Some(at) = at.filter(|at| at.root == named) else {
            toast_refused(window, cx, CHANGED);
            return;
        };
        match service(cx).trust(&at, confirmed.as_deref()) {
            Trust::Trusted(_) => self.refresh_git(cx),
            Trust::Refused(why) => toast_refused(window, cx, format!("Trust: {why}")),
            Trust::Confirm(root) if confirmed.is_none() => {
                let this = cx.entity().downgrade();
                let body = format!("The program in this pane reported {root}");
                confirm(window, cx, "Trust a reported folder?", body, "Trust", "Cancel", {
                    move |yes, window, cx| {
                        if yes {
                            let _ = this.update(cx, |ws, cx| {
                                ws.trust_repo(pane, &root.clone(), Some(root), window, cx);
                            });
                        }
                    }
                });
            }
            Trust::Confirm(_) => toast_refused(window, cx, CHANGED),
        }
    }

    /// Switch branch's list (`showBranchMenu`): the current branch with ✓ and nothing to click
    /// (#608), then "Checkout by name…" for one not in the list.
    fn branch_items(
        &self,
        root: String,
        branches: Vec<String>,
        current: Option<String>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        let checkout = |branch: Option<String>| {
            let (this, root) = (this.clone(), root.clone());
            move |window: &mut Window, cx: &mut App| {
                let (root, branch) = (root.clone(), branch.clone());
                let _ = this.update(cx, |ws, cx| ws.checkout(root, branch, window, cx));
            }
        };
        let mut items: Vec<MenuItem> = branches
            .iter()
            .map(|branch| {
                if current.as_deref() == Some(branch) {
                    MenuItem::item(branch.clone(), |_, _| {}).current(true).inert()
                } else {
                    MenuItem::item(branch.clone(), checkout(Some(branch.clone())))
                }
            })
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.push(MenuItem::item("Checkout by name…", checkout(None)));
        items
    }

    /// Switches the repository to `branch`; without one, asks for its name first.
    fn checkout(
        &mut self,
        root: String,
        branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(branch) = branch else {
            let this = cx.entity().downgrade();
            let opts = PromptOptions {
                title: "Switch branch".into(),
                initial: "".into(),
                placeholder: "branch name (e.g. develop)".into(),
                ok_label: "Switch".into(),
                cancel_label: "Cancel".into(),
                validate: Some(branch_check()),
            };
            prompt(window, cx, opts, move |name, window, cx| {
                if let Some(name) = name {
                    let _ = this.update(cx, |ws, cx| ws.checkout(root, Some(name), window, cx));
                }
            });
            return;
        };
        self.in_background(
            window,
            cx,
            move |git| git.checkout_branch(&root, &branch),
            |ws, done, window, cx| {
                match done {
                    Ok(c) if c.detached => {
                        toast(window, cx, format!("Checked out {} (detached HEAD)", c.branch))
                    }
                    Ok(c) => toast(window, cx, format!("Switched to {}", c.branch)),
                    Err(e) => toast_refused(window, cx, format!("Checkout: {e}")),
                }
                ws.refresh_git(cx);
            },
        );
    }

    /// A new branch in a new worktree beside the repository, opened as a pane beside `pane` or as
    /// a tab (`handleNewWorktree`). The name is asked first, a free pane name suggested.
    fn new_worktree(
        &mut self,
        pane: PaneId,
        root: String,
        tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seed = name_seed() % 1_000_003;
        let name = pick_name(&self.tabs.used_names(), || seed as f64 / 1_000_003.0);
        let this = cx.entity().downgrade();
        let opts = PromptOptions {
            title: "New worktree".into(),
            initial: format!("mani/{}", worktree_slug(&name)).into(),
            placeholder: "branch name (e.g. mani/feature)".into(),
            ok_label: "Create".into(),
            cancel_label: "Cancel".into(),
            validate: Some(branch_check()),
        };
        prompt(window, cx, opts, move |branch, window, cx| {
            let Some(branch) = branch else { return };
            let _ = this.update(cx, |ws, cx| {
                ws.in_background(
                    window,
                    cx,
                    move |git| git.add_worktree(&root, &branch),
                    move |ws, added, window, cx| match added {
                        Ok(new) => {
                            ws.forget_kept(&new.path);
                            ws.open_worktree(pane, &new.path, tab, window, cx);
                            toast(window, cx, format!("Worktree ready · {}", new.path));
                        }
                        Err(e) => toast_refused(window, cx, format!("Worktree: {e}")),
                    },
                );
            });
        });
    }

    /// The fresh worktree as a pane to the right of `pane`, with its shell as a split takes it, or
    /// as a new tab. When `pane` closed while git worked, there is nothing to split. A torn-off
    /// pane has no tab to split either: the worktree opens as a tab of its own.
    pub(super) fn open_worktree(
        &mut self,
        pane: PaneId,
        path: &str,
        tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab || self.detached.panes.contains_key(&pane) {
            // A pane asked for keeps its picks, as a split takes them.
            let picks = self.panes.get(&pane).filter(|_| !tab).map(|src| src.launch.split());
            let picks = picks.unwrap_or_else(|| self.launcher.fresh());
            let launch = PaneLaunch { cwd: Some(path.into()), ..picks };
            let id = self.open_pane(launch.clone(), window, cx);
            self.tabs.open_tab(id, &launch);
            self.activate_in_main(id, window, cx);
            return;
        }
        let Some(src) = self.panes.get(&pane) else { return };
        let launch = PaneLaunch { cwd: Some(path.into()), ..src.launch.split() };
        self.select_tab_of(pane, window, cx);
        self.restore();
        let id = self.open_pane(launch.clone(), window, cx);
        if self.tabs.split(pane, Dir::Row, id, &launch) {
            self.activate(id, window, cx);
        } else {
            // No room beside it (#1187): a tab of its own, as from a pane out in a window.
            self.tabs.open_tab(id, &launch);
            self.activate_in_main(id, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_git::service::{Failed, Opts, Output};
    use std::sync::Mutex;

    type Calls = Arc<Mutex<Vec<String>>>;

    /// A fake git: `/repo` and below is a repository, anything else is none.
    fn fake(trusted: &[&str], calls: Calls) -> Git {
        let run = Box::new(move |argv: &[&str], cwd: &str, _: &Opts| {
            let args = &argv[2..]; // past the guard
            calls.lock().unwrap().push(format!("{cwd}: {}", args.join(" ")));
            let (code, stdout) = match args[0] {
                "rev-parse" if cwd.starts_with("/repo") => (0, "/repo\ntrue\n"),
                "rev-parse" => (128, ""),
                _ => (0, "# branch.oid a\0# branch.head main\0"),
            };
            Ok::<_, Failed>(Output { code, stdout: stdout.into(), stderr: String::new() })
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        for root in trusted {
            store.trust(root);
        }
        Git::new(run, store)
    }

    fn ask(pane: PaneId, cwd: &str) -> Ask {
        Ask { pane, cwd: cwd.into(), reported: false, root: None, last: None }
    }

    fn count(calls: &Calls, what: &str) -> usize {
        calls.lock().unwrap().iter().filter(|line| line.contains(what)).count()
    }

    /// #608: "Switch branch ▸" names the current branch on its right, and in its list the
    /// current one has its ✓ and nothing to click.
    #[gpui::test]
    fn the_branch_rows_name_the_current_branch(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let s = RepoStatus { branch: Some("main".into()), ..RepoStatus::default() };
                let menu = ws.repo_menu(1, "/repo", &s, cx);
                let right = menu.iter().find_map(|i| match i {
                    MenuItem::Submenu { label, right, .. } if label.as_ref() == "Switch branch" => {
                        Some(right.as_ref().map(|r| r.to_string()))
                    }
                    _ => None,
                });
                assert_eq!(right, Some(Some("main".into())));
                let branches = vec!["dev".to_owned(), "main".to_owned()];
                let rows = ws.branch_items("/repo".into(), branches, s.branch.clone(), cx);
                let state = |name: &str| {
                    rows.iter().find_map(|i| match i {
                        MenuItem::Item { label, current, inert, .. } if label.as_ref() == name => {
                            Some((*current, *inert))
                        }
                        _ => None,
                    })
                };
                assert_eq!(state("main"), Some((true, true)), "the current one");
                assert_eq!(state("dev"), Some((false, false)), "another one");
            })
        });
    }

    /// #253: the worktree rows offer "Compare lanes…" right after "Agent lanes…".
    #[gpui::test]
    fn the_menu_offers_to_compare_lanes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        let labels = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let menu = ws.repo_menu(1, "/repo", &RepoStatus::default(), cx);
                let label = |i: &MenuItem| match i {
                    MenuItem::Item { label, .. } => Some(label.to_string()),
                    _ => None,
                };
                menu.iter().filter_map(label).collect::<Vec<_>>()
            })
        });
        let at = labels.iter().position(|l| l == "Agent lanes…").expect("Agent lanes…");
        assert_eq!(labels.get(at + 1).map(String::as_str), Some("Compare lanes…"), "{labels:?}");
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
        let run = Box::new(move |argv: &[&str], cwd: &str, _: &Opts| {
            let stdout = if argv[2] == "rev-parse" {
                format!("{cwd}\ntrue\n")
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
            Ok::<_, Failed>(Output { code: 0, stdout, stderr: String::new() })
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
                spawn_root: spawn_root.map(String::from),
                root: Some(Ok(root.into())),
                status: None,
            };
            git.pane_root().map(|r| r.reported)
        };
        // The start folder's own repository, also after a `cd` around inside it.
        assert_eq!(at(None, Some("/repo"), "/repo"), Some(false));
        assert_eq!(at(Some("/repo/src"), Some("/repo"), "/repo"), Some(false));
        // Another repository, or one before the start folder's probe answered.
        assert_eq!(at(Some("/evil"), Some("/repo"), "/evil"), Some(true));
        assert_eq!(at(Some("/repo/src"), None, "/repo"), Some(true));
        assert!(PaneGit::default().pane_root().is_none());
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
