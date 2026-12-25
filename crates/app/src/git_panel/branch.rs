//! The line over the changes: the branch with its list, what is to push and to pull, and the menu
//! for what is done now and then.

use gpui::{Context, Div, MouseButton, MouseDownEvent, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::{epoch_ms, epoch_now_ms};
use trunkr_core::home::age;
use trunkr_core::picker::label_from_cwd;
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::branches::{Branch, Branches};
use trunkr_git::status::RepoStatus;
use trunkr_ui::{
    MenuFamily, MenuItem, PromptOptions, Tip, confirm, cut_text, flash, flash_refused, hsla,
    menu_anchor, motion, open_dropdown, prompt, rpx,
};

use super::{GitPanel, Job, Open};
use crate::icons::{self, icon};
use crate::workspace::{branch_check, git_service};

/// How many branches the list shows before the rest goes under "All branches".
const RECENT: usize = 8;

/// The branch, else the commit a detached HEAD is at.
fn head(status: &RepoStatus) -> String {
    match &status.branch {
        Some(branch) => visible_name(branch),
        None => format!("at {}", status.oid.chars().take(7).collect::<String>()),
    }
}

/// `↑2 ↓1`, and what it says in full. `None`: nothing to push or pull, or no upstream to tell.
fn to_sync(status: &RepoStatus, fetched: Option<String>) -> Option<(String, String)> {
    let count = |n: Option<i64>| n.filter(|&n| n > 0);
    let (ahead, behind) = (count(status.ahead), count(status.behind));
    let both = |push: &dyn Fn(i64) -> String, pull: &dyn Fn(i64) -> String, between: &str| {
        [ahead.map(push), behind.map(pull)].into_iter().flatten().collect::<Vec<_>>().join(between)
    };
    let short = both(&|n| format!("\u{2191}{n}"), &|n| format!("\u{2193}{n}"), " ");
    if short.is_empty() {
        return None;
    }
    let counts = both(&|n| format!("{n} to push"), &|n| format!("{n} to pull"), ", ");
    let upstream = status.upstream.as_deref().map(visible_name);
    let fetched = fetched.map(|age| format!("fetched {age}"));
    let long: Vec<String> = [Some(counts), upstream, fetched].into_iter().flatten().collect();
    Some((short, long.join(" \u{b7} ")))
}

/// The local branches for the list, the one checked out first, then the one last committed to.
fn local(branches: Branches) -> Vec<Branch> {
    let here = branches.here;
    let mut all: Vec<Branch> =
        branches.all.into_iter().filter(|branch| branch.remote.is_none()).collect();
    // A stable sort: the others stay as git lists them, the newest first.
    all.sort_by_key(|branch| Some(&branch.full) != here.as_ref());
    all
}

impl GitPanel {
    pub(super) fn render_branch(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let status = &open.changes.status;
        let running = match self.job() {
            Some(Job::Pull) => Some("Pulling\u{2026}"),
            Some(Job::Switch) => Some("Switching\u{2026}"),
            Some(Job::Discard) => Some("Discarding\u{2026}"),
            Some(Job::Undo) => Some("Bringing back\u{2026}"),
            Some(Job::Stage | Job::Commit(_)) | None => None,
        };
        let name = div()
            .id("git-branch")
            .debug_selector(|| "git-branch".into())
            .relative()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .min_w(px(0.0))
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(menu_anchor(Align::Left))
            .child(cut_text("git-branch-name", head(status)).min_w(px(0.0)))
            .child(icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.branch_menu(e.position, window, cx)
                }),
            );
        let fetched = open.fetched.and_then(|at| age(epoch_ms(at), epoch_now_ms()));
        let end = match running {
            Some(what) => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .child(motion::spinner("git-running", 14.0, hsla(t.text_dim), cx))
                    .child(what)
                    .into_any_element(),
            ),
            None => to_sync(status, fetched)
                .map(|(short, long)| Tip::new("git-to-sync", long, short).into_any_element()),
        };
        let end = end.map(|end| div().flex_none().text_color(hsla(t.text_dim)).child(end));
        let more = div()
            .id("git-more")
            .debug_selector(|| "git-more".into())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(tokens::ROW_H))
            .rounded(rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(menu_anchor(Align::Right))
            .child(icon(icons::MORE, 16.0).text_color(hsla(t.text_dim)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    let items = this.more_items(cx);
                    open_dropdown(window, cx, MenuFamily::Floating, e.position, items);
                }),
            );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .p(px(tokens::SPACE_XS))
            .child(name)
            .child(div().flex_1())
            .children(end)
            .child(Tip::new("git-more-tip", "More", more).flex_none())
    }

    /// The list under the branch's name, once git told the branches.
    fn branch_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root().map(str::to_owned) else { return };
        let (git, epoch) = (git_service(cx), self.epoch);
        let branches = cx.background_executor().spawn(async move { git.branches(&root) });
        cx.spawn_in(window, async move |this, cx| {
            let branches = branches.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.epoch != epoch {
                    return;
                }
                match branches {
                    Ok(branches) => {
                        let items = this.branch_items(branches, cx);
                        open_dropdown(window, cx, MenuFamily::Floating, at, items);
                    }
                    Err(why) => {
                        this.problem.set(why);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn branch_items(&self, branches: Branches, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let here = branches.here.clone();
        let mut all = local(branches);
        let row = |branch: Branch, cx: &mut Context<Self>| {
            let label = visible_name(&branch.name);
            if Some(&branch.full) == here.as_ref() {
                return MenuItem::item(label, |_, _| {}).current(true).inert();
            }
            let this = cx.weak_entity();
            let elsewhere = branch.worktree.clone();
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| match &branch.worktree {
                    Some(folder) => this.go_to_checkout(folder, window, cx),
                    None => this.switch(branch.name.clone(), window, cx),
                });
            });
            match elsewhere {
                Some(folder) => item.meta(format!("in {}", visible_name(&label_from_cwd(&folder)))),
                None => item,
            }
        };
        // One row more is a branch, not a list with one branch.
        let rest = if all.len() > RECENT + 1 { all.split_off(RECENT) } else { Vec::new() };
        let mut items: Vec<MenuItem> = all.into_iter().map(|branch| row(branch, cx)).collect();
        if !rest.is_empty() {
            let count = rest.len().to_string();
            let rest = rest.into_iter().map(|branch| row(branch, cx)).collect();
            items.push(MenuItem::submenu("More branches", rest).right(count));
        }
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        let this = cx.weak_entity();
        items.push(MenuItem::item("Checkout by name\u{2026}", move |window, cx| {
            let this = this.clone();
            let opts = PromptOptions {
                title: "Switch branch".into(),
                initial: "".into(),
                placeholder: "Branch name".into(),
                ok_label: "Switch".into(),
                cancel_label: "Cancel".into(),
                validate: Some(branch_check()),
            };
            prompt(window, cx, opts, move |name, window, cx| {
                if let Some(name) = name {
                    let _ = this.update(cx, |this, cx| this.switch(name, window, cx));
                }
            });
        }));
        items
    }

    /// The checkout that has the branch, in front.
    fn go_to_checkout(&self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let went = self.workspace.update(cx, |ws, cx| ws.choose_checkout(folder, window, cx));
        if !went.unwrap_or(false) {
            let folder = visible_name(folder);
            flash_refused(window, cx, format!("It is checked out in {folder}"));
        }
    }

    /// Switches the checkout on screen to `branch`. Asked first while an agent works in it.
    fn switch(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root().map(str::to_owned) else { return };
        let busy = self.workspace.upgrade().is_some_and(|ws| ws.read(cx).agent_works_in(&root, cx));
        if !busy {
            return self.switch_now(&root, branch, window, cx);
        }
        let this = cx.weak_entity();
        let (title, body) = ("An agent is working here", "Switching changes its files.");
        confirm(window, cx, title, body, "Switch anyway", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| this.switch_now(&root, branch, window, cx));
            }
        });
    }

    fn switch_now(
        &mut self,
        root: &str,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_start(root, window, cx) {
            return;
        }
        let Some(open) = self.open() else { return };
        let at = open.at.clone();
        let work = move |git: &trunkr_git::service::Git, at: &trunkr_git::service::RepoAt| {
            git.checkout_branch(&at.root, &branch)
        };
        self.run(at, Job::Switch, window, cx, work, |this, done, here, window, cx| match done {
            Ok(now) if here => {
                let name = visible_name(&now.branch);
                let detached = if now.detached { " (detached HEAD)" } else { "" };
                flash(window, cx, format!("Switched to {name}{detached}"));
            }
            Ok(_) => {}
            Err(why) => this.failed("Switch branch", why, here, window, cx),
        });
    }

    fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root().map(str::to_owned) else { return };
        if !self.may_start(&root, window, cx) {
            return;
        }
        let Some(open) = self.open() else { return };
        let work =
            |git: &trunkr_git::service::Git, at: &trunkr_git::service::RepoAt| git.pull(&at.root);
        let at = open.at.clone();
        self.run(at, Job::Pull, window, cx, work, |this, done, here, window, cx| match done {
            Ok(line) if here => flash(window, cx, visible_name(&line)),
            Ok(_) => {}
            Err(why) => this.failed("Pull", why, here, window, cx),
        });
    }

    /// Whether a job may start on `root`: it is still the checkout on screen, and nothing runs there.
    pub(super) fn may_start(
        &mut self,
        root: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.root() != Some(root) {
            return false;
        }
        if self.job().is_some() {
            flash_refused(window, cx, "Something still runs here");
            return false;
        }
        self.problem.clear();
        true
    }

    fn more_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(open) = self.open() else { return Vec::new() };
        let status = &open.changes.status;
        let this = cx.weak_entity();
        let item = |label: &str, press: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            MenuItem::item(SharedString::from(label.to_owned()), move |window, cx| {
                let _ = this.update(cx, |this, cx| press(this, window, cx));
            })
        };
        let pull = item("Pull", Self::pull);
        let pull = match (&status.upstream, status.behind) {
            (None, _) => pull.disabled().tip("This branch follows no other"),
            (Some(_), Some(behind)) if behind > 0 => pull.right(format!("\u{2193}{behind}")),
            _ => pull,
        };
        let amending = self.draft().is_some_and(|draft| draft.amend.is_some());
        let no_amend = match &open.operation {
            Some(operation) => Some(operation.kind.finish_first()),
            None if status.oid.is_empty() => Some("No commit yet"),
            None => None,
        };
        let amend = item("Amend last commit", Self::start_amend).current(amending);
        let amend = match no_amend {
            Some(why) => amend.disabled().tip(why),
            None if amending => amend.inert(),
            None => amend,
        };
        let mut items = vec![
            pull,
            item("Refresh", |this, _, cx| this.refresh(cx)),
            MenuItem::Separator,
            amend,
            MenuItem::Separator,
        ];
        let distrust = item("Stop trusting this repository", |this, window, cx| {
            let Some(root) = this.root().map(str::to_owned) else { return };
            let _ = this.workspace.update(cx, |ws, cx| ws.stop_trusting(root, window, cx));
        });
        items.extend(self.discarded_menu(cx));
        items.extend([MenuItem::Separator, distrust]);
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_where_the_checkout_is() {
        let status = RepoStatus {
            branch: Some("feat/login".into()),
            oid: "1a2b3c4d5e".into(),
            ahead: Some(2),
            behind: Some(1),
            upstream: Some("origin/feat/login".into()),
            ..RepoStatus::default()
        };
        assert_eq!(head(&status), "feat/login");
        assert_eq!(head(&RepoStatus { branch: None, ..status.clone() }), "at 1a2b3c4");
        let (short, long) = to_sync(&status, Some("12 min ago".into())).unwrap();
        assert_eq!(short, "\u{2191}2 \u{2193}1");
        let expected = "2 to push, 1 to pull \u{b7} origin/feat/login \u{b7} fetched 12 min ago";
        assert_eq!(long, expected);
        let behind = RepoStatus { ahead: Some(0), ..status.clone() };
        let (short, long) = to_sync(&behind, None).unwrap();
        assert_eq!((&*short, &*long), ("\u{2193}1", "1 to pull \u{b7} origin/feat/login"));
        assert_eq!(to_sync(&RepoStatus { behind: Some(0), ..behind }, None), None);
        // No upstream.
        assert_eq!(to_sync(&RepoStatus { ahead: None, behind: None, ..status }, None), None);
    }

    #[test]
    fn the_list_has_local_branches_the_one_here_first() {
        let branch = |full: &str, remote: Option<&str>| Branch {
            full: full.into(),
            name: full.rsplit('/').next().unwrap_or_default().into(),
            remote: remote.map(str::to_owned),
            id: String::new(),
            upstream: None,
            upstream_remote: None,
            push: None,
            push_remote: None,
            worktree: None,
            when: 0,
        };
        let all = vec![
            branch("refs/heads/new", None),
            branch("refs/remotes/origin/new", Some("origin")),
            branch("refs/heads/main", None),
            branch("refs/heads/old", None),
        ];
        let here = Some("refs/heads/main".to_owned());
        let names = |all: Vec<Branch>| all.into_iter().map(|b| b.name).collect::<Vec<_>>();
        let found = Branches { all: all.clone(), here, default: None };
        assert_eq!(names(local(found)), ["main", "new", "old"]);
        let detached = Branches { all, here: None, default: None };
        assert_eq!(names(local(detached)), ["new", "main", "old"]);
    }
}
