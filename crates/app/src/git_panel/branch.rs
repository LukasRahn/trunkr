//! The line over the changes: the branch with its list, what is to push and to pull, and the menu
//! for what is done now and then. And what the list does: switch, make a branch, delete one.

use gpui::{AnyElement, Context, Div, SharedString, Window, deferred, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::{epoch_ms, epoch_now_ms};
use trunkr_core::home::age;
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::branches::Branch;
use trunkr_git::graph::Oid;
use trunkr_git::remote::{Apart, Standing, There};
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::status::RepoStatus;
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, MenuFamily, MenuItem, Place, Popup, Pressed, PromptOptions,
    Tip, cut_text, hsla, menu_anchor, mono_ms, motion, open_dialog, open_dropdown, pressable,
    prompt, rpx,
};

use super::branch_list::{BranchList, Pick};
use super::changes::grouped;
use super::history::scope_name;
use super::remote::{why_not_force, why_not_pull, why_not_push};
use super::{GitPanel, Job, Open, Part, Shows, keeps_keys};
use crate::icons::{self, icon};
use crate::servers::{self, Servers};
use crate::workspace::onboarding::probe;
use crate::workspace::side_panel::GitWhere;
use crate::workspace::{branch_check, git_on, nav_button};

/// What the choice of History's branches keeps beside the parts: its first letters.
const SCOPE_LEAST: f32 = 56.0;

/// The branch, else the commit a detached HEAD is at.
fn head(status: &RepoStatus) -> String {
    match &status.branch {
        Some(branch) => visible_name(branch),
        None => format!("at {}", status.oid.chars().take(7).collect::<String>()),
    }
}

/// `↑2 ↓1`, and what it says in full. `None`: nothing to push or pull, or nowhere.
fn to_sync(standing: &Standing, fetched: Option<String>) -> Option<(String, String)> {
    type Of = fn(&Apart) -> u32;
    fn count(there: Option<&There>, of: Of) -> Option<(u32, &There)> {
        let there = there?;
        Some((of(there.apart.as_ref()?), there)).filter(|(n, _)| *n > 0)
    }
    let push = count(standing.target.as_ref(), |apart| apart.ahead);
    let pull = count(standing.pull_from(), |apart| apart.behind);
    let join = |parts: [Option<String>; 2], between: &str| {
        parts.into_iter().flatten().collect::<Vec<_>>().join(between)
    };
    let (pushes, pulls) = (push.map(|(n, _)| n), pull.map(|(n, _)| n));
    let short =
        join([pushes.map(|n| format!("\u{2191}{n}")), pulls.map(|n| format!("\u{2193}{n}"))], " ");
    let name = |there: &There| visible_name(there.shown());
    let long = match (push, pull) {
        (None, None) => return None,
        // To one place and from another.
        (Some((out, to)), Some((new, from))) if to.full != from.full => {
            format!("{out} to push to {}, {new} to pull from {}", name(to), name(from))
        }
        (Some((_, there)), _) | (_, Some((_, there))) => {
            let counts = join(
                [pushes.map(|n| format!("{n} to push")), pulls.map(|n| format!("{n} to pull"))],
                ", ",
            );
            format!("{counts} \u{b7} {}", name(there))
        }
    };
    let long = join([Some(long), fetched.map(|age| format!("fetched {age}"))], " \u{b7} ");
    Some((short, long))
}

/// Where the checkout goes.
#[derive(Clone, Debug)]
enum To {
    Branch(Branch),
    New(String),
}

impl GitPanel {
    pub(super) fn render_branch(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let status = &open.changes.status;
        let listed = self.branches.is_some();
        let name = div()
            .id("git-branch")
            .debug_selector(|| "git-branch".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .min_w(px(0.0))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_SM))
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .when(listed, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(t.hover_on(if listed { t.bg_active } else { t.bg }))))
            .child(probe(&self.name_at))
            .child(cut_text("git-branch-name", head(status)).min_w(px(0.0)))
            .child(icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)));
        let name = pressable(
            "git-branch",
            name,
            tokens::RADIUS_SM,
            cx.listener(|this, _: &Pressed, window, cx| match this.branches {
                Some(_) => this.close_branches(window, cx),
                None => this.open_branches(window, cx),
            }),
        );
        let fetched = open.fetched.and_then(|at| age(epoch_ms(at), epoch_now_ms()));
        let end = match self.job().filter(|job| job.shows == Shows::Line) {
            Some(job) => Some(self.render_running(job, t, cx)),
            None => to_sync(&open.standing, fetched.clone())
                .map(|(short, long)| Tip::new("git-to-sync", long, short).into_any_element()),
        };
        let end = end.map(|end| div().flex_none().text_color(hsla(t.text_dim)).child(end));
        let more = nav_button("git-more", icons::MORE, t)
            .debug_selector(|| "git-more".into())
            .child(menu_anchor(Align::Right));
        let more = pressable(
            "git-more",
            more,
            tokens::RADIUS_SM,
            cx.listener(|this, _: &Pressed, window, cx| {
                let (at, items) = (window.mouse_position(), this.more_items(cx));
                open_dropdown(window, cx, MenuFamily::Floating, at, items);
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
            .child(self.render_fetch(open, fetched, t, cx))
            .child(Tip::new("git-more-tip", "More", more).flex_none())
    }

    /// The parts of the tab under the branch, and beside the history which commits it lists.
    pub(super) fn render_parts(&self, open: &Open, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let history = self.part == Part::History;
        // The changes carry their own counts.
        let count = open.changes.entries.len();
        let count = (self.part != Part::Changes && count > 0).then(|| grouped(count));
        let part = |id: &'static str, label: &'static str, part: Part, count: Option<Div>| {
            let on = self.part == part;
            let el = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .h(px(24.0))
                .px(px(tokens::SPACE_SM))
                .rounded(rpx(tokens::RADIUS_XS))
                .text_color(hsla(if on { t.text } else { t.text_dim }))
                .map(|d| match on {
                    true => d.bg(hsla(t.bg_active)),
                    false => d.hover(|s| s.bg(hsla(t.hover))),
                })
                .child(label)
                .children(count);
            let show = cx.listener(move |this, _: &Pressed, _, cx| this.show_part(part, cx));
            pressable(id, el, tokens::RADIUS_XS, show)
        };
        let faint = |text: String| div().text_color(hsla(t.text_faint)).child(text);
        let changes = part("git-part-changes", "Changes", Part::Changes, count.map(faint));
        let scope = history.then(|| {
            let name = scope_name(self.history.read(cx).scope());
            let scope = div()
                .id("git-history-scope")
                .debug_selector(|| "git-history-scope".into())
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .h(px(24.0))
                .px(px(tokens::SPACE_SM))
                .rounded(rpx(tokens::RADIUS_XS))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.bg(hsla(t.hover)))
                .child(cut_text("git-history-scope-name", name))
                .child(icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)))
                .child(menu_anchor(Align::Right));
            let show = cx.listener(|this, _: &Pressed, window, cx| {
                this.history.update(cx, |history, cx| history.scope_menu(window, cx));
            });
            let scope = pressable("git-history-scope", scope, tokens::RADIUS_XS, show);
            // What the parts leave it; a line of its own only in a very narrow panel.
            let rest = div().flex().flex_1().flex_basis(px(SCOPE_LEAST)).min_w(px(0.0));
            rest.justify_end().child(scope)
        });
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .px(px(tokens::SPACE_XS))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .child(changes)
            .child(part("git-part-history", "History", Part::History, None))
            .child(part("git-part-pull", "Pull request", Part::PullRequest, None))
            .children(scope)
    }

    /// ⟳: what is new at the remote. Without one it looks at the files again.
    fn render_fetch(
        &self,
        open: &Open,
        fetched: Option<String>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let remote = open.standing.has_remote();
        let button =
            nav_button("git-fetch", icons::RELOAD, t).debug_selector(|| "git-fetch".into());
        let fetch = cx.listener(
            move |this, _: &Pressed, window, cx| {
                if remote { this.fetch(window, cx) } else { this.refresh(cx) }
            },
        );
        let button = pressable("git-fetch", button, tokens::RADIUS_SM, fetch);
        let tip = match fetched {
            _ if !remote => "Refresh".to_owned(),
            Some(age) => format!("Fetch \u{b7} last {age}"),
            None => "Fetch".into(),
        };
        Tip::new("git-fetch-tip", tip, button).flex_none()
    }

    /// What runs, with a × where it can be ended.
    pub(super) fn render_running(
        &self,
        job: &Job,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cancel = job.watch.clone().map(|watch| {
            let button = nav_button("git-cancel", icons::CLOSE, t)
                .debug_selector(|| "git-cancel".into())
                .on_click(move |_, _, _| watch.cancel());
            Tip::new("git-cancel-tip", "Cancel", button)
        });
        div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .child(motion::spinner("git-running", 14.0, hsla(t.text_dim), cx))
            .child(job.says)
            .children(cancel)
            .into_any_element()
    }

    /// The list under the branch's name, once git told the branches.
    pub(super) fn open_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        let (git, epoch) = (git_on(&at.disk, cx), self.epoch);
        let branches = cx.background_executor().spawn(async move { git.branches(&at.root) });
        cx.spawn_in(window, async move |this, cx| {
            let branches = branches.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Hidden or on another checkout by now.
                if this.epoch != epoch || !this.in_panel || this.branches.is_some() {
                    return;
                }
                match branches {
                    Ok(branches) => {
                        let inside = this.keys.focus.contains_focused(window, cx);
                        let before = window.focused(cx).filter(|_| inside);
                        let list = cx.new(|cx| BranchList::new(branches, window, cx));
                        let heard = cx.subscribe_in(&list, window, |this, _, pick, window, cx| {
                            this.picked(pick, window, cx)
                        });
                        this.branches = Some((list, before, heard));
                    }
                    Err(why) => this.problem.set(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The keyboard goes back to where it was in the panel, else to the panes, unless a press took
    /// it elsewhere.
    fn close_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((list, before, _)) = self.branches.take() else { return };
        if list.read(cx).has_focus(window, cx) {
            let workspace = self.workspace.clone();
            window.defer(cx, move |window, cx| match before {
                Some(before) => window.focus(&before, cx),
                None => _ = workspace.update(cx, |ws, cx| ws.keys_to_panes(window, cx)),
            });
        }
        cx.notify();
    }

    fn picked(&mut self, pick: &Pick, window: &mut Window, cx: &mut Context<Self>) {
        // A press on the name closes it by itself.
        if matches!(pick, Pick::Nothing(Some(at)) if self.name_at.get().contains(at)) {
            return;
        }
        self.close_branches(window, cx);
        match pick {
            Pick::Nothing(_) => {}
            Pick::Delete(name) => self.delete_branch(name.clone(), window, cx),
            Pick::New(name) => self.switch(To::New(name.clone()), window, cx),
            Pick::Branch(branch) => match &branch.worktree {
                Some(folder) => self.go_to_checkout(folder, window, cx),
                None => self.switch(To::Branch((**branch).clone()), window, cx),
            },
        }
    }

    pub(super) fn render_branches(&self, _: &mut Context<Self>) -> Option<AnyElement> {
        let (list, ..) = self.branches.as_ref()?;
        let place = Place::Dropdown(self.name_at.get(), Align::Left);
        let popup = Popup::new(place).child(keeps_keys(div()).child(list.clone()));
        Some(deferred(popup).with_priority(1).into_any_element())
    }

    /// The checkout that has the branch, in front.
    fn go_to_checkout(&self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(disk) = self.checkout().map(|at| at.disk.clone()) else { return };
        let went =
            self.workspace.update(cx, |ws, cx| ws.choose_checkout(&disk, folder, window, cx));
        if !went.unwrap_or(false) {
            let line = format!("It is checked out in {}", visible_name(folder));
            self.tell(Err(&line), window, cx);
        }
    }

    /// Whether something that changes the files can start: nothing runs, and no operation is open.
    pub(super) fn may_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<RepoAt> {
        let at = self.checkout()?.clone();
        if !self.may_start(&at, window, cx) {
            return None;
        }
        if let Some(why) = self.open()?.in_the_way() {
            self.tell(Err(why), window, cx);
            return None;
        }
        Some(at)
    }

    /// Switches the checkout on screen. Asked first while an agent works in it, and where the commit
    /// it is on would be lost from sight.
    fn switch(&mut self, to: To, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        // A new branch starts right here: no file changes, and the commit is on it.
        if matches!(to, To::New(_)) {
            return self.switch_now(to, true, window, cx);
        }
        let what = "Switching changes its files.";
        self.past_agent(&at, what, "Switch anyway", window, cx, |this, window, cx| {
            this.switch_now(to, false, window, cx)
        });
    }

    /// The commit checked out is on no branch.
    fn ask_adrift(&mut self, to: To, window: &mut Window, cx: &mut Context<Self>) {
        #[derive(Clone, Copy, PartialEq)]
        enum Say {
            Stay,
            Keep,
            Leave,
        }
        let choices = vec![
            Choice::new("Cancel", ChoiceKind::Normal, Say::Stay),
            Choice::new("Switch anyway", ChoiceKind::Danger, Say::Leave),
            Choice::new("New branch\u{2026}", ChoiceKind::Primary, Say::Keep),
        ];
        let mut ask = DialogOptions::new("These commits are on no branch", choices);
        ask.body = Some("Switching away loses them from sight.".into());
        let (this, epoch) = (cx.weak_entity(), self.epoch);
        open_dialog(window, cx, ask, move |say, window, cx| {
            let _ = this.update(cx, |this, cx| match say {
                Say::Stay => {}
                _ if this.epoch != epoch => this.tell_moved(window, cx),
                Say::Keep => this.ask_new_branch(window, cx),
                Say::Leave => this.switch_now(to, true, window, cx),
            });
        });
    }

    fn ask_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        let opts = PromptOptions {
            title: "New branch".into(),
            initial: "".into(),
            placeholder: "Branch name".into(),
            ok_label: "Create".into(),
            cancel_label: "Cancel".into(),
            validate: Some(branch_check()),
        };
        let this = cx.weak_entity();
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.switch(To::New(name), window, cx);
                }
            });
        });
    }

    /// Makes a branch at a commit of the history of `at`. The one checked out stays.
    pub(super) fn ask_branch_at(
        &mut self,
        at: RepoAt,
        id: Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.still_at(&at, window, cx) {
            return;
        }
        let opts = PromptOptions {
            title: format!("New branch at {}", id.short()).into(),
            initial: "".into(),
            placeholder: "Branch name".into(),
            ok_label: "Create".into(),
            cancel_label: "Cancel".into(),
            validate: Some(branch_check()),
        };
        let this = cx.weak_entity();
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) && this.may_start(&at, window, cx) {
                    this.branch_at(name, id, window, cx);
                }
            });
        });
    }

    fn branch_at(&mut self, name: String, id: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.open().map(|open| open.at.clone()) else { return };
        let (said, began) = (format!("Created {}", visible_name(&name)), mono_ms());
        let work = move |git: &Git, at: &RepoAt| git.branch_at(at, &name, id);
        self.run(
            at,
            Job::quiet(),
            window,
            cx,
            work,
            move |this, done, here, window, cx| match done {
                Ok(()) => this.worked("New branch", &said, began, here, window, cx),
                Err(why) => this.failed("New branch", why, here, window, cx),
            },
        );
    }

    /// `sure`: also where that loses the commit checked out from sight. Else it is looked at first, and
    /// asked.
    fn switch_now(&mut self, to: To, sure: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.may_change(window, cx) else { return };
        let detached = self.open().is_some_and(|open| open.changes.status.branch.is_none());
        let (name, began) = (
            match &to {
                To::Branch(branch) => visible_name(&branch.name),
                To::New(name) => visible_name(name),
            },
            mono_ms(),
        );
        let work = {
            let to = to.clone();
            move |git: &Git, at: &RepoAt| {
                if detached && !sure && git.is_adrift(at)? {
                    return Ok(false);
                }
                match &to {
                    To::Branch(branch) => git.switch(at, branch),
                    To::New(name) => git.new_branch(at, name),
                }
                .map(|()| true)
            }
        };
        let job = Job::new(Shows::Line, "Switching\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(false) if here => this.ask_adrift(to, window, cx),
            Ok(false) => {}
            Ok(true) => {
                let said = format!("Switched to {name}");
                this.worked("Switch branch", &said, began, here, window, cx)
            }
            Err(why) => this.failed("Switch branch", why, here, window, cx),
        });
    }

    fn delete_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        if !self.may_start(&at, window, cx) {
            return;
        }
        let (branch, began) = (name.clone(), mono_ms());
        let work = move |git: &Git, at: &RepoAt| git.delete_branch(at, &branch);
        let job = Job::new(Shows::Line, "Deleting\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(()) => {
                let said = format!("Deleted {}", visible_name(&name));
                this.worked("Delete branch", &said, began, here, window, cx)
            }
            Err(why) => this.failed("Delete branch", why, here, window, cx),
        });
    }

    fn more_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(open) = self.open() else { return Vec::new() };
        let (status, standing) = (&open.changes.status, &open.standing);
        let this = cx.weak_entity();
        let item = |label: &str, why_not: Option<&'static str>, press: PressMenu| {
            let (this, at) = (this.clone(), open.at.clone());
            let item = MenuItem::item(SharedString::from(label.to_owned()), move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        press(this, window, cx)
                    }
                });
            });
            match why_not {
                Some(why) => item.disabled().tip(why),
                None => item,
            }
        };
        let in_the_way = open.in_the_way();
        let count = |item: MenuItem, sign: &str, n: Option<u32>| match n.filter(|&n| n > 0) {
            Some(n) => item.right(format!("{sign}{n}")),
            None => item,
        };
        let apart = |there: Option<&There>| there.and_then(|there| there.apart);
        let mut items = Vec::new();
        if standing.has_remote() {
            let why = in_the_way.or(why_not_pull(standing));
            let pull = item("Pull", why, |this, window, cx| this.pull(Shows::Line, window, cx));
            let why = in_the_way.or(why_not_push(standing));
            let push = item("Push", why, |this, window, cx| this.push(Shows::Line, window, cx));
            let why = in_the_way.or(why_not_force(standing));
            let new = apart(standing.pull_from()).map(|apart| apart.behind);
            let out = apart(standing.target.as_ref()).map(|apart| apart.ahead);
            items.extend([
                item("Fetch", None, |this, window, cx| this.fetch(window, cx)),
                count(pull, "\u{2193}", new),
                match &standing.target {
                    None if standing.branch.is_some() && in_the_way.is_none() => {
                        self.push_to_menu(standing, cx)
                    }
                    _ => count(push, "\u{2191}", out),
                },
                item("Force push\u{2026}", why, |this, window, cx| {
                    this.ask_force(Shows::Line, window, cx)
                }),
                MenuItem::Separator,
            ]);
        }
        let amending = self.draft().is_some_and(|draft| draft.amend.is_some());
        let no_amend = match &open.operation {
            Some(operation) => Some(operation.kind.finish_first()),
            None if status.oid.is_empty() => Some("No commit yet"),
            None => None,
        };
        let amend = item("Amend last commit", no_amend, Self::start_amend).current(amending);
        items.extend([if amending { amend.inert() } else { amend }, MenuItem::Separator]);
        let no_stash = match in_the_way {
            None if open.is_clean() => Some("There is nothing to stash"),
            None if status.oid.is_empty() => Some("No commit yet"),
            why => why,
        };
        items.push(item("Stash all changes", no_stash, Self::stash_all));
        items.extend(self.stashes_menu(cx));
        items.extend(self.discarded_menu(cx));
        let distrust = item("Stop trusting this repository", None, |this, window, cx| {
            let Some(at) = this.checkout().cloned() else { return };
            let _ = this.workspace.update(cx, |ws, cx| ws.stop_trusting(at, window, cx));
        });
        items.extend([MenuItem::Separator, distrust]);
        if let GitWhere::Server(place) = &self.at {
            let (name, profile) = (servers::name(&place.profile, cx), place.profile.clone());
            let label = format!("Disconnect from {}", name.unwrap_or_default());
            items.push(MenuItem::item(label, move |_, cx| Servers::disconnect(&profile, cx)));
        }
        items
    }
}

/// What a row of the menu does.
type PressMenu = fn(&mut GitPanel, &mut Window, &mut Context<GitPanel>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_where_the_checkout_is() {
        let status = RepoStatus {
            branch: Some("feat/login".into()),
            oid: "1a2b3c4d5e".into(),
            ..RepoStatus::default()
        };
        assert_eq!(head(&status), "feat/login");
        assert_eq!(head(&RepoStatus { branch: None, ..status }), "at 1a2b3c4");
    }

    #[test]
    fn what_is_to_push_and_to_pull_says_where() {
        let there = |remote: &str, name: &str, ahead, behind| There {
            apart: Some(Apart { ahead, behind }),
            ..There::new(remote, name)
        };
        let on = |target: There, upstream: There| Standing {
            branch: Some("feat/login".into()),
            upstream: Some(upstream),
            target: Some(target),
            ..Standing::default()
        };
        let both = there("origin", "feat/login", 2, 1);
        let both = on(both.clone(), both);
        let (short, long) = to_sync(&both, Some("12 min ago".into())).unwrap();
        assert_eq!(short, "\u{2191}2 \u{2193}1");
        let expected = "2 to push, 1 to pull \u{b7} origin/feat/login \u{b7} fetched 12 min ago";
        assert_eq!(long, expected);
        let behind = there("origin", "x", 0, 1);
        let (short, long) = to_sync(&on(behind.clone(), behind), None).unwrap();
        assert_eq!((&*short, &*long), ("\u{2193}1", "1 to pull \u{b7} origin/x"));
        let fork = on(there("fork", "x", 2, 0), there("origin", "main", 5, 3));
        let (short, long) = to_sync(&fork, None).unwrap();
        assert_eq!(short, "\u{2191}2 \u{2193}3");
        assert_eq!(long, "2 to push to fork/x, 3 to pull from origin/main");
        let level = there("origin", "x", 0, 0);
        assert_eq!(to_sync(&on(level.clone(), level), None), None);
        assert_eq!(to_sync(&Standing::default(), None), None);
        // Not published yet: nothing says how much there is to push.
        assert_eq!(to_sync(&on(There::new("origin", "x"), There::new("origin", "x")), None), None);
    }
}
