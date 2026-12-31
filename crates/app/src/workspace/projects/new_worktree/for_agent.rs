//! A new worktree that an agent asks for, to hand part of its work to another one (`hand_off`'s
//! `worktree`): on a new branch from the last commit of the branch it works on, with what the project's
//! worktrees get ([`super::super::setup`]). Nothing is made before the user's yes on the card, which
//! shows the whole [`Plan`]; the asking agent hears what came of it.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::{Context, Window};
use trunkr_core::agent_tools::Outcome;
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::setup::short_name;
use trunkr_core::projects::{Kept, Place, Project, Setup, Topic};
use trunkr_core::sftp::visible_name;
use trunkr_git::branches::Branch;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, NewBranch, NewWorktree};
use trunkr_git::worktrees::{Named, bases, named};

use super::super::pending::Begin;
use super::super::setup::Then;
use super::super::{from_disk, on_disk};
use super::{Form, NO_COMMIT, Opens, Start, WORDS, branch_label, look, make_with};
use crate::agent_tools::Reply;
use crate::config;
use crate::workspace::continue_with::Goes;
use crate::workspace::git::service_on;
use crate::workspace::projects::setup::WORKTREE_SETUP;
use crate::workspace::{Message, Workspace};

const CREATING: &str = "It is being created already.";

/// The worktree an agent asks for, as its card shows it and as it is made.
#[derive(Clone, Debug)]
pub(in crate::workspace) struct Plan {
    /// One of its project's saved entries' ids.
    project: String,
    pub branch: String,
    base: Branch,
    /// As the sidebar has it.
    pub folder: String,
    /// The files it gets, and the command that runs in it before the agent starts: only one the user
    /// agreed to.
    pub setup: Setup,
}

impl Plan {
    /// The branch it starts from.
    pub fn from(&self) -> String {
        branch_label(&self.base)
    }
}

/// Who asked for it, and the agent that is to start in it.
pub(in crate::workspace) struct PlannedFor {
    pub pane: PaneId,
    /// That agent.
    pub goes: Goes,
    /// What it reads, and the file it is in.
    pub brief: String,
    pub path: PathBuf,
    /// Hears what came of it: where the new pane is, or by `until` how far it is.
    pub reply: Option<Reply>,
    pub until: Instant,
    /// How its answer begins: "The user agreed".
    pub agreed: &'static str,
}

impl PlannedFor {
    fn tell(&self, done: Result<String, String>) {
        answer(self.reply.as_ref(), self.agreed, done);
    }
}

/// The first answer counts: the call is over with it.
fn answer(reply: Option<&Reply>, agreed: &str, done: Result<String, String>) {
    let Some(reply) = reply else { return };
    let _ = reply.try_send(match done {
        Ok(what) => Outcome::ok(format!("{agreed}: {what}")),
        Err(why) => Outcome::error(format!("{agreed}, but it did not happen: {why}")),
    });
}

/// Why branch `name` cannot be a new one, for the agent that asked for it.
fn taken(name: &str, leads: Named) -> Option<String> {
    let other = "Give another name";
    Some(match leads {
        Named::New => return None,
        Named::Local(_) => format!("There is a branch {name} already. {other}."),
        Named::Open(folder) => format!(
            "Branch {name} is checked out in \"{}\". Give that as `folder`, or another name.",
            visible_name(folder)
        ),
        Named::Remote(there) => format!("There is {} already. {other}.", branch_label(there)),
        Named::Barred(there) => {
            format!("Git makes no {name} beside branch {}. {other}.", branch_label(there))
        }
    })
}

impl Workspace {
    /// The worktree for the new branch `name` that pane `pane`'s agent asks for, which works in `there`:
    /// `then` gets it once git was asked, or why there can be none, in words for that agent.
    pub(in crate::workspace) fn plan_worktree(
        &mut self,
        (pane, there): (PaneId, &Path),
        name: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Plan, String>, &mut Context<Self>) + 'static,
    ) {
        let own = || self.spot_of_tab(self.tab_index_of_pane(pane)?);
        let Some(spot) = self.spot_of_folder(&there.to_string_lossy()).or_else(own) else {
            return then(self, Err("You work in no project of Trunkr's.".into()), cx);
        };
        let project = self.projects.built[spot.0].clone();
        if project.server().is_some() {
            return then(self, Err("The project is on a server.".into()), cx);
        }
        let (id, root) = match self.repository_of(&project.id) {
            Ok((project, root)) => (project.id, root),
            Err(_) => {
                let why = "The project is no git repository that the user trusts.";
                return then(self, Err(why.into()), cx);
            }
        };
        let own = project.checkouts[spot.1].branch.clone();
        let setup = self.setup_agreed(&project, cx);
        let git = service_on(&Disk::Here, cx);
        let asked = cx.background_executor().spawn(async move {
            let repo = look(&git, &root)?;
            if let Some(why) = taken(&name, named(&repo.branches, &name, repo.folds)) {
                return Err(why);
            }
            let is_own = |b: &&Branch| b.remote.is_none() && Some(&b.name) == own.as_ref();
            let base = repo.branches.all.iter().find(is_own);
            let base = base.or_else(|| bases(&repo.branches).first().copied());
            let base = base.ok_or(format!("{NO_COMMIT}."))?.clone();
            let folder = git.free_worktree_dir(&root, &name, &repo.entries, &Watch::default())?;
            let folder = from_disk(&Disk::Here, &folder).ok_or("No folder can be called so.")?;
            Ok(Plan { project: id, branch: name, base, folder, setup })
        });
        cx.spawn(async move |this, cx| {
            let plan = asked.await;
            let _ = this.update(cx, |ws, cx| {
                let plan = plan.and_then(|plan| match ws.is_pending(&plan.folder) {
                    true => Err(CREATING.into()),
                    false => Ok(plan),
                });
                then(ws, plan, cx)
            });
        })
        .detach();
    }

    /// Makes the worktree of `plan`, with a row under its project meanwhile as for one of the user's,
    /// and starts the agent in it once its setup is over. `Err`: nothing began.
    pub(in crate::workspace) fn make_planned(
        &mut self,
        plan: Plan,
        ask: PlannedFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (project, root) = self.repository_of(&plan.project).map_err(str::to_owned)?;
        if self.is_pending(&plan.folder) {
            return Err(CREATING.into());
        }
        // Not one the user took back since the card came up.
        let command = Some(&plan.setup.run).filter(|run| !run.is_empty());
        let command = command.filter(|run| config::confirmed(cx, run)).cloned();
        let agent = Start::Agent(ask.goes.def);
        let opens = Opens {
            start: agent,
            account: self.account_beside(ask.pane, ask.goes.def.commands[0], cx),
            line: Some(trunkr_pulse::handoff::continue_line(&ask.path, true)),
            name: visible_name(&plan.branch),
        };
        let again = Form {
            branch: plan.branch.clone(),
            from: Some(plan.base.full.clone()),
            start: Some(agent),
            account: opens.account.clone(),
            message: opens.line.clone().unwrap_or_default(),
            setup: true,
        };
        if self.projects.kept.is_folded(&project) {
            self.keep(|kept: &mut Kept, _| kept.fold(&project, false), cx);
        }
        let id = plan.project.clone();
        let begin = Begin {
            name: plan.branch.clone(),
            folder: plan.folder.clone(),
            project: Some(project.folder.clone()),
            words: &WORDS,
            percent: |_| None,
            again: Rc::new(move |ws, key, why, window, cx| {
                ws.ask_worktree(&id, again.clone(), Some(why), Some(key), window, cx)
            }),
        };
        if let Some(reply) = ask.reply.clone() {
            let left = ask.until.saturating_duration_since(Instant::now());
            let (agreed, branch) = (ask.agreed, plan.branch.clone());
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(left).await;
                let says = format!(
                    "the worktree for {branch} is still being made. The agent starts in it by \
                     itself; get_context lists its pane then."
                );
                answer(Some(&reply), agreed, Ok(says));
            })
            .detach();
        }
        let (branch, base) = (plan.branch.clone(), plan.base.clone());
        let (files, heard) = (plan.setup.files.clone(), (ask.reply.clone(), ask.agreed));
        self.begin(
            begin,
            move |git, watch| {
                let new = NewBranch::From { name: &branch, base: &base };
                let made = make_with(git, &root, &new, &files, watch);
                if let Err(why) = &made {
                    let why = if watch.cancelled() { "The user cancelled it" } else { why };
                    let why = why.lines().next().unwrap_or_default().to_owned();
                    answer(heard.0.as_ref(), heard.1, Err(why));
                }
                made
            },
            move |ws, (new, problem), window, cx| {
                ws.planned_made(&project.folder, (new, problem, command), opens, ask, window, cx)
            },
            window,
            cx,
        );
        Ok(())
    }

    /// The worktree an agent asked for is there.
    fn planned_made(
        &mut self,
        project: &str,
        (mut new, problem, command): (NewWorktree, Option<String>, Option<String>),
        opens: Opens,
        ask: PlannedFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = opens.name.clone();
        let topic = Topic { fixed: true, ..Topic::default() };
        let Some(place) = self.enter_made(project, &mut new, topic, cx) else {
            ask.tell(Err("the project was removed from Trunkr".into()));
            return self.say(Message::news(name, "Created. The project is gone"), cx);
        };
        self.save_session(|_, _| {}, cx);
        for note in new.note.into_iter().chain(problem) {
            self.say(Message::failed(name.clone(), note), cx);
        }
        let Some(command) = command else {
            self.offer_setup(project, cx);
            return self.start_planned(&place, &opens, &ask, window, cx);
        };
        let folder = on_disk(&place.folder).1;
        ask.tell(Ok(format!(
            "the worktree for {} is in \"{folder}\". {} runs there first, as the user wants it for \
             this project; then the agent starts in it, in a tab of its own, and get_context lists \
             its pane.",
            new.branch,
            visible_name(&short_name(&command)),
        )));
        let at = place.clone();
        let then = Then {
            who: opens.start.label().into(),
            go: Box::new(move |ws, window, cx| ws.start_planned(&at, &opens, &ask, window, cx)),
        };
        self.begin_setup(place, name, command, Some(then), window, cx);
    }

    /// The agent starts in the new worktree `place`, as the helper of the one that asked. Where that
    /// one's pane is no more it starts all the same: the user agreed to it, and its brief is written.
    fn start_planned(
        &mut self,
        place: &Place,
        opens: &Opens,
        ask: &PlannedFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spot_of_place(place).is_none() || self.is_ending(&place.folder) {
            return ask.tell(Err("the worktree is gone".into()));
        }
        let folder = PathBuf::from(&place.folder);
        let (path, brief) = (&ask.path, &ask.brief);
        match self.start_successor(ask.pane, &ask.goes, path, brief, Some(folder), window, cx) {
            Ok(at) => ask
                .tell(Ok(format!("a new agent starts {at} and gets the brief once it is ready."))),
            Err(why) => {
                ask.tell(Err(why));
                self.open_where_seen(opens, place, window, cx);
            }
        }
    }

    /// The new worktree of the project in `folder` got no command to run. Where that is because nobody
    /// picked anything yet, or agreed to it on this device, a message says so and leads to where one
    /// does.
    pub(super) fn offer_setup(&mut self, folder: &str, cx: &mut Context<Self>) {
        let is = |p: &&Project| same_path(&p.folder, folder, super::WINDOWS);
        let Some(project) = self.projects.built.iter().find(is).cloned() else { return };
        if let Some(setup) = self.projects.kept.setup_of(&project) {
            if !config::confirmed(cx, &setup.run) {
                let run = visible_name(&short_name(&setup.run));
                self.lead_to_setup(&project, format!("{run} did not run: agree to it first"), cx);
            }
            return;
        }
        let Some(root) = self.trusted_root(&project.id) else { return };
        let git = service_on(&Disk::Here, cx);
        let looked = cx
            .background_executor()
            .spawn(async move { git.setup_offers(&root, &Watch::default()) });
        cx.spawn(async move |this, cx| {
            let Ok(offers) = looked.await else { return };
            let mut lacks = offers.files.iter().filter(|file| file.likely);
            let Some(first) = lacks.next() else { return };
            let more = match lacks.count() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let says = format!("New worktrees have no {}{more}", visible_name(&first.path));
            let _ = this.update(cx, |ws, cx| ws.lead_to_setup(&project, says, cx));
        })
        .detach();
    }

    fn lead_to_setup(&mut self, project: &Project, says: String, cx: &mut Context<Self>) {
        let id = project.id.clone();
        let said = Message::news(visible_name(&project.name), says);
        let said = said.action(WORKTREE_SETUP, move |ws: &mut Workspace, window, cx| {
            ws.ask_setup(&id, window, cx)
        });
        self.say(said, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, sync_channel};

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::agent_tools::{ALLOW_ALL, ALLOWED, HAND_OFF, HandOff, HandOffTo};
    use trunkr_core::agents;

    use super::super::beside;
    use super::super::tests::{all_made, has};
    use super::*;
    use crate::agent_tools::ToolRequest;
    use crate::agents::Agents;
    use crate::workspace::agent_asks::tests::click_of;
    use crate::workspace::projects::clone::tests::until;
    use crate::workspace::projects::tests::{
        change, folders, plain, real_repository, tab, window_in,
    };

    /// What pane 1's agent hears of a hand-off into a new worktree on `branch`.
    fn hand_off(
        view: &Entity<Workspace>,
        branch: &str,
        cx: &mut VisualTestContext,
    ) -> Receiver<Outcome> {
        let (reply, heard) = sync_channel(1);
        let until = Instant::now() + std::time::Duration::from_secs(60);
        let (to, brief) = (HandOffTo::Worktree(branch.into()), "# Fix login\nThe steps".to_owned());
        let ask = HandOff { brief, agent: None, to };
        let request = ToolRequest::HandOff { pane: 1, ask, until, reply: reply.into() };
        change(view, cx, |ws, window, cx| ws.agent_asks(request, window, cx));
        heard
    }

    /// What comes on `heard`, however long git takes.
    fn hears(
        view: &Entity<Workspace>,
        heard: &Receiver<Outcome>,
        cx: &mut VisualTestContext,
    ) -> Outcome {
        let said = std::cell::RefCell::new(None);
        until(view, cx, |_| {
            let mut said = said.borrow_mut();
            *said = said.take().or_else(|| heard.try_recv().ok());
            said.is_some()
        });
        said.take().unwrap()
    }

    /// An agent in the window on `shop` hands off: the card says all that is made, nothing is there
    /// before its yes, and then the new agent waits for the setup in a tab of its own, as the helper of
    /// the one that asked.
    #[gpui::test]
    fn an_agent_hands_off_into_a_new_worktree(cx: &mut TestAppContext) {
        let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        std::fs::write(PathBuf::from(shop).join(".git/info/exclude"), ".env\n").unwrap();
        std::fs::write(PathBuf::from(shop).join(".env"), "KEY=1\n").unwrap();
        plain(shop, &["branch", "taken"]);
        plain(shop, &["checkout", "-qb", "mine"]);
        // Not the installed one: this test starts no agent.
        let found = vec![(agents::find("claude").unwrap(), "echo claude")];
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) }));
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop, "shell": shell,
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs = vec![tab(1, "1", shop, Some("shop"))];
        let (view, cx) = window_in(data.path(), entries, tabs, cx);
        cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
        until(&view, cx, |ws| ws.trusted_root("shop").is_some());
        crate::workspace::pulse::tests::activate_window(cx);

        // A name that is one already gets no card.
        let heard = hand_off(&view, "taken", cx);
        let no = hears(&view, &heard, cx);
        cx.update(|_, cx| assert!(view.read(cx).asks.is_empty()));
        assert!(no.is_error && no.text.contains("There is a branch taken already"), "{no:?}");

        // The first time the command and the files are nobody's yet.
        let setup = Setup::new([".env".to_owned()], "echo set> made.txt");
        change(&view, cx, |ws, _, cx| {
            let project = ws.projects.built[0].clone();
            ws.keep_setup(&project, setup, cx);
        });
        // Leave to hand off, and for most tools, is none for a new worktree.
        cx.update(|_, cx| {
            config::set_setting(cx, ALLOW_ALL, true.into());
            config::set_setting(cx, ALLOWED, json!({HAND_OFF: true}));
        });
        let heard = hand_off(&view, "fix/login", cx);
        until(&view, cx, |ws| ws.asks.len() == 1);
        for line in ["a new worktree from mine", "fix/login", ".env", "echo set> made.txt"] {
            assert!(has(line, cx), "the card does not say {line}");
        }
        assert_eq!(plain(shop, &["worktree", "list"]).lines().count(), 1, "made before the yes");
        click_of(1, "Start", cx);
        cx.update(|_, cx| assert!(view.read(cx).asks.is_empty(), "its yes did not count"));
        until(&view, cx, |ws| all_made(ws) && ws.tabs.count() == 2);
        let folder = beside(&Disk::Here, shop, "fix/login");
        assert!(PathBuf::from(&folder).join(".env").is_file(), "its file was not copied");
        assert!(PathBuf::from(&folder).join("made.txt").is_file(), "the command did not run first");
        let said = hears(&view, &heard, cx);
        assert!(!said.is_error && said.text.contains("echo runs there first"), "{said:?}");
        change(&view, cx, |ws, window, cx| {
            let new = *ws.panes.keys().max().unwrap();
            assert_eq!(ws.active, 1, "it took the screen");
            assert_eq!(ws.place_of_pane(new).unwrap().folder, folder);
            assert_eq!(ws.pane_label(new, cx).to_string(), "Fix login");
            assert!(ws.waits_for(1, new), "the one that asked cannot reach it");
            let line = &ws.briefs[0].line;
            assert!(line.contains("the agent who wrote it in another one"), "{line}");
            ws.close_pane(new, window, cx);
        });
        assert_eq!(plain(&folder, &["log", "--format=%s"]), "first");
    }
}
