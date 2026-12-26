//! What the worktrees are called by the work in them. The first agent that starts in one gives it
//! its name, once, as soon as it is known what that agent works on: by the title of its
//! conversation, or by the name an agent gave its pane. Which worktree has which agent and name is
//! kept on this device ([`trunkr_core::projects::Topic`]). A branch Trunkr made for a worktree
//! before there was a topic takes the topic's words too.

use std::time::Instant;

use gpui::{AppContext as _, Context};
use trunkr_core::git_names::topic_branch;
use trunkr_core::home::same_path;
use trunkr_core::layout::{given_name, named_by, named_in};
use trunkr_core::projects::{TabFacts, place_of, topic_name};
use trunkr_core::session::Conversation;
use trunkr_git::branches::NamedBranch;

use super::{WINDOWS, on_disk};
use crate::workspace::Workspace;
use crate::workspace::git::service_on;

/// How often a run tries to rename one branch while something else is under way in its worktree.
const TRIES: u8 = 10;

/// An agent that may give a worktree its name.
struct Worker {
    since: Instant,
    folder: String,
    of: Conversation,
    /// What it works on, and whether that is its own word (`name_pane`), not a title.
    topic: Option<(String, bool)>,
}

impl Workspace {
    /// The conversations in the panes, the one that began first first.
    fn workers(&self) -> Vec<Worker> {
        let worker = |(&pane, p): (&_, &crate::workspace::Pane)| {
            let thread = p.agent.remembered.as_ref().filter(|_| p.launch.ssh.is_none())?;
            let (since, folder) = p.agent.began.as_ref()?;
            let leaf = self.leaf(pane);
            let own = leaf.filter(|leaf| named_by(leaf) == Some("agent"));
            let own = own.filter(|leaf| named_in(leaf).is_none_or(|about| about == thread.id));
            let own = own.and_then(given_name).map(|name| (name.to_owned(), true));
            let titled = || Some((topic_name(p.agent.title.as_deref()?)?, false));
            Some(Worker {
                since: *since,
                folder: folder.to_string_lossy().into_owned(),
                of: (thread.agent.name().to_owned(), thread.id.clone()),
                topic: own.or_else(titled),
            })
        };
        let mut workers: Vec<Worker> = self.panes.iter().filter_map(worker).collect();
        workers.sort_by_key(|worker| worker.since);
        workers
    }

    /// The worktrees take their names from the agents in them: one has begun, or says what it works
    /// on, or git listed another worktree.
    pub(in crate::workspace) fn follow_topics(&mut self, cx: &mut Context<Self>) {
        if self.quit.under_way {
            return;
        }
        let workers = self.workers();
        let runs = |of: &Conversation| workers.iter().any(|worker| worker.of == *of);
        let projects = &mut self.projects;
        let mut changed = false;
        for worker in &workers {
            let at = TabFacts { entry: None, place: None, folder: Some(&worker.folder) };
            // Never the project's own folder.
            let spot = place_of(&at, &projects.built, &projects.home, WINDOWS);
            if let Some((project, checkout)) = spot.filter(|spot| spot.1 > 0) {
                let folder = &projects.built[project].checkouts[checkout].folder;
                changed |= projects.kept.claim(folder, &worker.of, runs, WINDOWS);
            }
            if let Some((name, own)) = &worker.topic {
                changed |= projects.kept.name_by(&worker.of, name, *own);
            }
        }
        if changed {
            self.keep(|_, _| {}, cx);
            // The app may end before the next autosave, and the conversation is not asked again.
            self.save_session(|_, _| {}, cx);
        }
        self.name_branches(cx);
    }

    /// The branches that Trunkr made without a name take that of their worktree's topic. Nothing is
    /// said where one cannot; while something else is under way there it is tried again.
    fn name_branches(&mut self, cx: &mut Context<Self>) {
        let unnamed = self.projects.kept.topics.iter().filter_map(|(folder, topic)| {
            Some((folder.clone(), topic.branch.clone()?, topic.name.clone()?))
        });
        for (folder, made, name) in unnamed.collect::<Vec<_>>() {
            let there = |p: &&trunkr_core::projects::Project| {
                p.checkouts.iter().any(|checkout| same_path(&checkout.folder, &folder, WINDOWS))
            };
            let project = self.projects.built.iter().find(there).map(|p| p.folder.clone());
            let Some(project) = project.filter(|project| self.is_reachable(project)) else {
                continue;
            };
            let tries = self.projects.naming.entry(folder.clone()).or_default();
            if tries.running || tries.done >= TRIES {
                continue;
            }
            tries.running = true;
            tries.done += 1;
            let (disk, at) = on_disk(&folder);
            let git = service_on(&disk, cx);
            let named = cx.background_spawn(async move {
                // A topic with nothing in it that a branch can be called.
                let Some(slug) = topic_branch(&name) else { return NamedBranch::Never };
                git.name_branch(&at, &made, &slug)
            });
            cx.spawn(async move |this, cx| {
                let named = named.await;
                let _ = this.update(cx, |ws, cx| ws.branch_named(&project, &folder, named, cx));
            })
            .detach();
        }
    }

    fn branch_named(
        &mut self,
        project: &str,
        folder: &str,
        named: NamedBranch,
        cx: &mut Context<Self>,
    ) {
        self.projects.naming.entry(folder.to_owned()).or_default().running = false;
        if named == NamedBranch::Later {
            return;
        }
        self.projects.naming.remove(folder);
        self.keep(|kept, _| kept.topic_mut(folder, WINDOWS).branch = None, cx);
        if let NamedBranch::Done(name) = named {
            log::info!("the branch in {folder} is {name} now");
            // Its row's tooltip and the panes there have the new name at once.
            self.project_changed(project, cx);
            self.refresh_git(cx);
        }
    }
}
