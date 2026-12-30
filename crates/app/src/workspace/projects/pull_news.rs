//! What happened to the pull requests of the checkouts while nobody looked at them: one was merged, or
//! its checks ended. One message for each, which leads to what comes next: "Finish", or the failures
//! into the agent's prompt. Only what was seen open since the app started is told of ([`News`]), and
//! nothing while its pull request is on screen.

use gpui::{Context, Window};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::sftp::visible_name;
use trunkr_git::checks::Tally;
use trunkr_git::github::{PullRequest, Stage};
use trunkr_git::pulls::{News, RowPull};
use trunkr_git::run::Watch;
use trunkr_git::service::Disk;
use trunkr_pulse::bell::Target;

use super::WINDOWS;
use super::remove::some_names;
use crate::git_panel::gh_on;
use crate::workspace::send::Put;
use crate::workspace::{Message, Workspace};

/// As many merged at once are one message.
const MANY: usize = 3;
/// How many failed checks a message names, and how many on hover.
const NAMED: usize = 2;
const NAMED_ON_HOVER: usize = 20;

/// `2 failed on #12`: a line under it names the checks.
fn failed_title(pull: &PullRequest) -> String {
    format!("{} failed on #{}", Tally::of(&pull.checks).failed, pull.number)
}

impl Workspace {
    /// Whether the pull request of the checkout in `folder` is on screen.
    pub(super) fn shows_pull(&self, folder: &str, cx: &gpui::App) -> bool {
        let chosen = self.chosen_place().is_some_and(|at| same_path(&at.folder, folder, WINDOWS));
        let panel = self.git_panel.as_ref();
        chosen && self.page.is_none() && panel.is_some_and(|panel| panel.read(cx).shows_pull())
    }

    /// Tells what `happened` to the pull requests of these checkouts of `project`.
    pub(super) fn tell_pulls(
        &mut self,
        project: &str,
        mut happened: Vec<(String, RowPull, News)>,
        cx: &mut Context<Self>,
    ) {
        happened.retain(|(folder, ..)| !self.is_removing(folder));
        let merged = happened.iter().filter(|(.., news)| *news == News::Merged);
        let merged: Vec<u64> = merged.map(|(_, pull, _)| pull.number).collect();
        if merged.len() >= MANY {
            happened.retain(|(.., news)| *news != News::Merged);
            let names: Vec<String> = merged.iter().map(|number| format!("#{number}")).collect();
            let said = Message::news(
                format!("{} pull requests were merged", merged.len()),
                some_names(&names, 5, ", "),
            );
            let project = project.to_owned();
            self.say(
                said.action("Clean up\u{2026}", move |ws, window, cx| {
                    ws.clean_up_worktrees(&project, window, cx)
                }),
                cx,
            );
        }
        for (folder, pull, news) in happened {
            match news {
                News::Merged => self.say_merged(folder, pull, cx),
                News::Passed => {
                    let title = format!("Checks passed on #{}", pull.number);
                    let said = Message::news(title, visible_name(&pull.title));
                    self.say(said.at(Target::Pull(folder)), cx);
                }
                News::Failed => self.look_at_failed(project.to_owned(), folder, pull, cx),
            }
        }
    }

    fn say_merged(&mut self, folder: String, pull: RowPull, cx: &mut Context<Self>) {
        let title = format!("#{} was merged", pull.number);
        let said = Message::news(title, visible_name(&pull.title)).at(Target::Pull(folder.clone()));
        let tip = self.finish_tip(&Disk::Here, &folder, &pull.base);
        let on = self
            .spot_in(&folder)
            .and_then(|(at, row)| self.projects.built[at].checkouts[row].branch.clone());
        let (Some(tip), Some(branch)) = (tip, on) else { return self.say(said, cx) };
        let finish = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.finish_pull(&folder, &branch, &pull, window, cx)
        };
        self.say(said.why(tip).action("Finish", finish), cx);
    }

    /// How many failed, and which, is told once none of the others runs any more.
    fn look_at_failed(
        &mut self,
        project: String,
        folder: String,
        pull: RowPull,
        cx: &mut Context<Self>,
    ) {
        let gh = gh_on(&Disk::Here, cx);
        let of = pull.clone();
        let whole = cx.background_executor().spawn(async move {
            // Without an answer it is asked again with the next look.
            gh.whole(&of, &Watch::default()).ok()
        });
        cx.spawn(async move |this, cx| {
            let whole = whole.await;
            let _ = this.update(cx, |ws, cx| {
                let again = whole.as_ref().is_none_or(|it| Tally::of(&it.checks).running > 0);
                match whole {
                    _ if again => ws.watch_pull(&project, &pull),
                    // Somebody runs them again, or it was merged all the same.
                    Some(it) if it.stage != Stage::Open || it.failed().is_empty() => {}
                    Some(it) if !ws.shows_pull(&folder, cx) => ws.say_failed(folder, it, cx),
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn say_failed(&mut self, folder: String, pull: PullRequest, cx: &mut Context<Self>) {
        let names: Vec<String> =
            pull.failed().iter().map(|check| visible_name(&check.name)).collect();
        let said = Message::failed(failed_title(&pull), some_names(&names, NAMED, ", "));
        let said = said.at(Target::Pull(folder.clone()));
        let said = match names.len() > NAMED {
            true => said.why(some_names(&names, NAMED_ON_HOVER, "\n")),
            false => said,
        };
        if self.agent_for(&folder, cx).is_none() {
            return self.say(said, cx);
        }
        let send = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.send_failures(&folder, pull.clone(), window, cx)
        };
        self.say(said.action("Send to agent", send), cx);
    }

    /// The agent of the checkout in `folder`: of several the one the user was in last.
    pub(super) fn agent_for(&self, folder: &str, cx: &gpui::App) -> Option<PaneId> {
        let place = self.place_at(self.spot_in(folder)?)?;
        let agents = self.agents_in(&place, cx);
        let last = self.last_pane_in(Some(&place)).filter(|pane| agents.contains(pane));
        last.or_else(|| agents.first().copied())
    }

    fn send_failures(
        &mut self,
        folder: &str,
        pull: PullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = failed_title(&pull);
        let Some(pane) = self.agent_for(folder, cx) else {
            return self.say(Message::failed(title, "Its agent is gone"), cx);
        };
        let gh = gh_on(&Disk::Here, cx);
        let told = cx.background_executor().spawn(async move { gh.told(&pull, &Watch::default()) });
        cx.spawn_in(window, async move |this, cx| {
            let told = told.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                let sent = told.map_err(|trouble| trouble.line());
                let sent = sent.and_then(|text| {
                    ws.deliver(pane, &text, Put::Send, window, cx).map_err(str::to_owned)
                });
                ws.say_sent(pane, &title, "Told what failed", sent.map(|_| ()), cx);
            });
        })
        .detach();
    }

    /// A text about `what` went to the agent in pane `pane`, which `told` says, or did not.
    pub(super) fn say_sent(
        &mut self,
        pane: PaneId,
        what: &str,
        told: &str,
        sent: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let said = match sent {
            Ok(()) => Message::news(self.pane_label(pane, cx).to_string(), told).brief(),
            Err(why) => Message::failed(what, format!("Not sent. {why}")),
        };
        self.say(said.pane(pane), cx);
    }
}
