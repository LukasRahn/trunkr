//! Projects on a server: what their rows say of the connection to it, which click connects it, and
//! what ends there with a pane.
//!
//! Wherever a folder of the projects is asked for, one on a server is its
//! [`ServerPlace::text`](trunkr_core::server_place::ServerPlace::text); [`on_disk`] leads from there
//! to the git that is asked and the path that git takes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{App, Context, Window};
use trunkr_core::agents::{AGENTS, AgentDef};
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{GitState, Place, Project, listing_key, move_to_server};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::ssh::{SshRef, destination_of, profile_destination};
use trunkr_core::ssh_reconnect::in_words;
use trunkr_git::service::Disk;
use trunkr_ui::confirm;

use super::{Projects, WINDOWS};
use crate::config;
use crate::servers::{self, Link, Servers};
use crate::workspace::host_paste::profile_connection;
use crate::workspace::settings::Cat;
use crate::workspace::{Message, Workspace};

/// What nobody can know of a server while it is not connected.
pub(super) const NOT_CONNECTED: &str = "Not connected";

/// The disk `folder` is on, a project's or a checkout's, and its path there.
pub(in crate::workspace) fn on_disk(folder: &str) -> (Disk, String) {
    match ServerPlace::of_text(folder) {
        Some(there) => (Disk::Server(Arc::from(there.profile.as_str())), there.folder),
        None => (Disk::Here, folder.to_owned()),
    }
}

/// The folder `path` that git named on `disk`, as the projects have it. `None`: no folder there can
/// be called so.
pub(in crate::workspace) fn from_disk(disk: &Disk, path: &str) -> Option<String> {
    match disk {
        Disk::Here => Some(path.to_owned()),
        Disk::Server(profile) => Some(ServerPlace::new(profile, path)?.text()),
    }
}

/// A server that a project is on, as the rows speak of it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct There {
    /// `None`: this device has no such SSH profile.
    pub name: Option<String>,
    /// Who logs in, and where: `me@build.example`.
    pub to: String,
    pub link: Link,
}

impl There {
    fn of(id: &str, cx: &App) -> There {
        let profiles = config::ssh_profiles(cx);
        let profile = profiles.iter().find(|p| p.get("id").and_then(|v| v.as_str()) == Some(id));
        There {
            name: servers::name(id, cx),
            to: profile.map(|p| visible_name(&profile_destination(p))).unwrap_or_default(),
            link: servers::link(id, cx),
        }
    }

    pub fn is_on(&self) -> bool {
        self.link == Link::On
    }

    /// What stands at the end of the project's row: the server, and how its connection is. Offline
    /// is one of which nothing is connected; `live`: a terminal there is.
    pub fn says(&self, live: bool) -> String {
        let name = self.name.as_deref().unwrap_or_default();
        let state = match &self.link {
            Link::Connecting => "connecting\u{2026}",
            Link::Retry { .. } => "reconnecting\u{2026}",
            Link::Off | Link::Held | Link::Failed(_) if !live => "offline",
            Link::On | Link::Off | Link::Held | Link::Failed(_) => return name.into(),
        };
        format!("{name} \u{b7} {state}")
    }

    /// Why Git and Files have no connection, and all that ssh said of it.
    pub fn why(&self) -> Option<(String, Option<String>)> {
        self.name.as_ref()?;
        match &self.link {
            Link::On | Link::Connecting => None,
            Link::Off | Link::Held => Some((NOT_CONNECTED.into(), None)),
            Link::Retry { .. } => Some(("Connection lost. Reconnecting\u{2026}".into(), None)),
            Link::Failed(why) => {
                let (short, all) = (visible_name(in_words(why)), visible_name(why));
                let all = Some(all).filter(|all| *all != short);
                Some((short, all))
            }
        }
    }

    /// The folder `path` there, by the server's name: `build-box · /home/me/work/api`.
    pub fn place(&self, path: &str) -> String {
        let folder = visible_name(path);
        self.name.as_ref().map_or(folder.clone(), |name| format!("{name} \u{b7} {folder}"))
    }

    /// The same by how it is reached: `me@build.example · /home/me/work/api`.
    pub fn folder(&self, path: &str) -> String {
        match self.to.is_empty() {
            true => visible_name(path),
            false => format!("{} \u{b7} {}", self.to, visible_name(path)),
        }
    }
}

/// Which command of `def` a login shell found among `found`. `None`: it is not there.
fn command_of(def: &AgentDef, found: &[String]) -> Option<&'static str> {
    let there = |command: &&str| found.iter().any(|found| found == command);
    let command = def.commands.iter().copied().find(|command| there(command))?;
    def.needs.is_none_or(|needs| there(&needs)).then_some(command)
}

/// The agents of the catalog on a server: which command starts each, `None` for one that was not
/// found there. Those found come first. `None` in `found`: nobody looked yet, so all may be there.
pub(in crate::workspace) fn agents_there(
    found: Option<&[String]>,
) -> Vec<(&'static AgentDef, Option<&'static str>)> {
    let command = |def: &'static AgentDef| match found {
        Some(found) => command_of(def, found),
        None => def.commands.first().copied(),
    };
    let mut all: Vec<_> = AGENTS.iter().map(|def| (def, command(def))).collect();
    all.sort_by_key(|(_, command)| command.is_none());
    all
}

impl Projects {
    /// The server project `project` is on, if it is on one.
    pub(in crate::workspace) fn there(&self, project: &Project) -> Option<&There> {
        self.servers.get(&project.server()?.profile)
    }

    /// Whether git's word on `project` may be an old one: its server was not asked in this run, or
    /// cannot be now.
    pub(in crate::workspace) fn is_old(&self, project: &Project) -> bool {
        let Some(there) = self.there(project) else { return false };
        let listing = self.listings.get(&listing_key(&project.folder, WINDOWS));
        !there.is_on() || listing.is_none_or(|listing| listing.error.is_some())
    }
}

impl Workspace {
    /// Looks up the servers of the projects.
    pub(super) fn refresh_servers(&mut self, cx: &App) {
        let ids = self.projects.built.iter().filter_map(|p| Some(p.server()?.profile));
        let now: HashMap<String, There> = ids.map(|id| (id.clone(), There::of(&id, cx))).collect();
        self.projects.servers = now;
    }

    /// The connection to a server came up, dropped or was given up, or its agents were found: the
    /// rows of its projects say so, and git is asked about them once it can be.
    pub(in crate::workspace) fn projects_follow_servers(&mut self, cx: &mut Context<Self>) {
        self.refresh_servers(cx);
        let on: HashSet<String> = self
            .projects
            .servers
            .iter()
            .filter(|(_, there)| there.is_on())
            .map(|(id, _)| id.clone())
            .collect();
        let new: Vec<String> = on.difference(&self.projects.asked).cloned().collect();
        self.projects.asked = on;
        let on_new = |p: &&Project| p.server().is_some_and(|at| new.contains(&at.profile));
        let folders: Vec<String> =
            self.projects.built.iter().filter(on_new).map(|p| p.folder.clone()).collect();
        for folder in folders {
            self.look_at_project(&folder, true, cx);
        }
    }

    /// The server `place` is on, where it is on one.
    pub(in crate::workspace) fn server_of(&self, place: &Place) -> Option<&There> {
        self.projects.servers.get(&place.server()?.profile)
    }

    /// What the step on the checkout in `folder` waits for, while that is another one's end on the same
    /// server: "Waiting for the push in Shop".
    pub(crate) fn waits_in(&self, folder: &str, cx: &App) -> Option<String> {
        let at = ServerPlace::of_text(folder)?;
        let (what, there) = servers::waits_for(&at.profile, &at.folder, cx)?;
        let project = ServerPlace::new(&at.profile, &there)
            .and_then(|there| Some(self.project_with(&there.text())?.name.clone()));
        let name = project.unwrap_or_else(|| there.rsplit('/').next().unwrap_or_default().into());
        Some(format!("Waiting for {what} in {}", visible_name(&name)))
    }

    /// Whether a terminal here is connected to server `profile`.
    pub(in crate::workspace) fn is_live_on(&self, profile: &str) -> bool {
        self.panes.iter().any(|(id, pane)| {
            let to = pane.launch.ssh.as_ref().and_then(SshRef::from_json);
            let over = pane.refusal.is_some()
                || self.ssh_panes.get(id).is_some_and(|state| state.ended.is_some());
            !over && matches!(to, Some(SshRef::Profile { id }) if id == profile)
        })
    }

    /// The user went to `place`: a server it is on gets connected, unless they disconnected it.
    pub(in crate::workspace) fn reach(&self, place: &Place, cx: &mut Context<Self>) {
        let Some(at) = place.server() else { return };
        let link = servers::link(&at.profile, cx);
        if matches!(link, Link::Off | Link::Failed(_) | Link::Retry { .. }) {
            Servers::connect(&at.profile, cx);
        }
    }

    /// The servers that something open is on: the checkout in front, the tabs' panes and projects,
    /// and a folder the user is choosing.
    pub(in crate::workspace) fn servers_in_use(&self) -> impl Iterator<Item = String> {
        let panes = self.panes.values().filter_map(|pane| pane.launch.server_place());
        let tabs = (0..self.tabs.count()).filter_map(|index| self.place_of_tab(index)?.server());
        let chosen = self.chosen_place().and_then(|place| place.server());
        let all = panes.chain(tabs).chain(chosen).map(|at| at.profile);
        all.chain(self.projects.choosing.clone())
    }

    /// A dialog asks for a folder on server `profile`, which stays connected meanwhile. `None`: it
    /// is closed, or asks for one of this device.
    pub(in crate::workspace) fn choosing_on(&mut self, profile: Option<String>) {
        self.projects.choosing = profile;
    }

    /// Whether a pane here is on the terminal `session` of server `profile`.
    pub(crate) fn has_terminal(&self, profile: &str, session: &str) -> bool {
        self.panes.values().any(|pane| pane.is_on(profile, session))
    }

    /// The user closes `panes`: what runs on in them on a server ends too, the agents among it. Where
    /// the server cannot be told now, the user is.
    pub(in crate::workspace) fn end_there(&mut self, panes: &[PaneId], cx: &mut Context<Self>) {
        for &id in panes {
            let Some(pane) = self.panes.get(&id) else { continue };
            let session = pane.launch.ssh_session.clone();
            let Some((at, session)) = pane.launch.server_place().zip(session) else { continue };
            // A saved tab opened again is on the same terminal, which runs on for that one.
            let shares = |(other, pane): (&PaneId, &crate::workspace::Pane)| {
                !panes.contains(other) && pane.is_on(&at.profile, &session)
            };
            if self.panes.iter().any(shares) {
                continue;
            }
            let title = self.pane_label(id, cx).to_string();
            // Its shell is over already, or never began: nobody has to be told that it runs on.
            let over = pane.refusal.is_some() || self.ssh_panes.get(&id).is_some_and(|s| s.over);
            let now = profile_connection(pane.launch.ssh.as_ref(), &config::ssh_profiles(cx));
            let [was, now] =
                [pane.ssh_connection.as_ref(), now.as_ref()].map(|c| c.map(destination_of));
            // Its profile is gone, or leads to another server now: nothing reaches this one.
            if was != now {
                if let Some(was) = was.filter(|_| !over) {
                    let line = format!("Still running on {}", visible_name(&was));
                    self.say(Message::failed(title, line), cx);
                }
                continue;
            }
            let ended = servers::end_terminal(&at.profile, &session, &title, cx);
            cx.spawn(async move |this, cx| {
                if ended.await || over {
                    return;
                }
                let _ = this.update(cx, |ws, cx| {
                    // Brought back meanwhile.
                    if ws.has_terminal(&at.profile, &session) {
                        return;
                    }
                    let Some(name) = servers::name(&at.profile, cx) else { return };
                    let until = match servers::link(&at.profile, cx) {
                        Link::On => "",
                        _ => " until you connect",
                    };
                    let said = Message::failed(title, format!("Still running on {name}{until}"));
                    ws.say(
                        said.action("Show", |ws, window, cx| {
                            ws.open_settings_on(Cat::Servers, window, cx)
                        }),
                        cx,
                    );
                });
            })
            .detach();
        }
    }

    /// Project `id`, which is on a server, is in the folder `to` from now on, on every device. What
    /// this device keeps of it goes along; its open panes run on where they are until the user
    /// restarts them.
    pub(super) fn put_project_there(
        &mut self,
        id: &str,
        to: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).cloned() else { return };
        let Some(from) = project.server().filter(|from| from != to) else { return };
        config::update(cx, |c| move_to_server(c, &project, to));
        let (own, new) = (project.folder.as_str(), to.text());
        // A worktree lies where it lay beside the project, if the other server has it.
        let moved = |folder: &str| -> String {
            let at = ServerPlace::of_text(folder).filter(|at| at.profile == from.profile);
            let Some(at) = at else { return folder.to_owned() };
            at.moved(&from, to).map_or_else(|| folder.to_owned(), |at| at.text())
        };
        for index in 0..self.tabs.count() {
            let place = self.tabs.place(index).filter(|place| place.project == own);
            if let Some(place) = place.map(|place| Place::here(&new, &moved(&place.folder))) {
                self.tabs.set_place(index, Some(place));
            }
        }
        if let Some(chosen) = self.projects.chosen.as_mut().filter(|at| at.project == own) {
            *chosen = Place::here(&new, &new);
        }
        self.projects.kept.move_folders(moved, WINDOWS);
        self.projects.listings.remove(&listing_key(own, WINDOWS));
        self.refresh_projects(cx);
        self.projects_follow_servers(cx);
        self.look_at_project(&new, true, cx);
        cx.notify();
        let place = Place::here(&new, &new);
        self.reach(&place, cx);
        self.offer_restart_there(&place, &from, to, window, cx);
    }

    /// The panes of the project in `place` that run on in the folder `from` restart in `to`, once the
    /// user says so.
    fn offer_restart_there(
        &mut self,
        place: &Place,
        from: &ServerPlace,
        to: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs = (0..self.tabs.count()).filter(|&index| {
            self.place_of_tab(index).is_some_and(|at| at.project == place.project)
        });
        let old = |pane: &PaneId| {
            let at = self.panes.get(pane).and_then(|pane| pane.launch.server_place());
            Some((*pane, at.filter(|at| at.profile == from.profile)?.moved(from, to)?))
        };
        let panes: Vec<PaneId> = tabs.flat_map(|index| self.panes_in_tab(index)).collect();
        let panes: Vec<(PaneId, ServerPlace)> = panes.iter().filter_map(old).collect();
        if panes.is_empty() {
            return;
        }
        let (this, project) = (cx.weak_entity(), place.project.clone());
        confirm(
            window,
            cx,
            "Restart panes in the new folder?",
            "What runs in them ends. Later leaves them in the old folder.",
            "Restart panes",
            "Later",
            move |restart, window, cx| {
                if restart {
                    let _ = this.update(cx, |ws, cx| {
                        panes
                            .iter()
                            .for_each(|(pane, at)| ws.move_pane_there(*pane, at, window, cx));
                        ws.opened_there(&project, cx);
                    });
                }
            },
        );
    }

    /// The panes of the open saved tabs of the project on `folder` run in the folder it is in now.
    fn opened_there(&mut self, folder: &str, cx: &mut Context<Self>) {
        for index in 0..self.tabs.count() {
            let Some(id) = self.tabs.tab(index).and_then(|tab| tab.workspace_id.clone()) else {
                continue;
            };
            let ours = self.place_of_tab(index).is_some_and(|at| at.project == folder);
            if let Some(root) = self.workspace_root(&id, cx).filter(|_| ours) {
                self.tabs.set_workspace(index, Some((id, root)));
            }
        }
    }

    /// Pane `pane` starts anew in the folder `at`, in its place, with its name and its command.
    fn move_pane_there(
        &mut self,
        pane: PaneId,
        at: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(old) = self.panes.get(&pane).map(|pane| pane.launch.clone()) else { return };
        let PaneLaunch { ssh, ssh_folder, .. } = PaneLaunch::on_server(at);
        self.restart_on(pane, PaneLaunch { ssh, ssh_folder, ssh_session: None, ..old }, window, cx);
    }

    /// Whether git may be asked about the project on `folder` for a change of it: its server is
    /// connected, or it is on this device.
    pub(super) fn is_reachable(&self, folder: &str) -> bool {
        ServerPlace::of_text(folder)
            .is_none_or(|at| self.projects.servers.get(&at.profile).is_some_and(There::is_on))
    }

    /// What git found of project `project` can be acted on: a server's only while it is connected.
    pub(in crate::workspace) fn is_repo_in_reach(&self, project: &Project) -> bool {
        project.git == GitState::Repo && self.is_reachable(&project.folder)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
    use serde_json::{Value, json};
    use trunkr_core::projects::last_listings;
    use trunkr_core::session::Tab;
    use trunkr_core::workspace_about;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::service::{Git, PaneRoot, Trust};
    use trunkr_git::trust::ServerTrust;

    use super::*;
    use crate::workspace::AddServerProject;
    use crate::workspace::projects::clone::tests::{click, draw, title};
    use crate::workspace::projects::tests::{change, shown, tab, window};

    const API: &str = "/home/me/work/api";

    /// A window on the project "API" in [`API`] of the server build-box, which nothing connected yet.
    fn on_a_server(
        tabs: Vec<Tab>,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let at = |id: &str, name: &str, profile: &str, folder: &str| {
            json!({"id": id, "name": name, "rootCwd": "", "grid": {"rows": 1, "cols": 1},
                "server": {"profile": profile, "folder": folder}})
        };
        let entries = json!([at("api", "API", "p1", API), at("gone", "Old", "p7", "/srv/old")]);
        let (view, cx) = window(entries, tabs, cx);
        cx.update(|window, cx| {
            Servers::install(window.window_handle().downcast::<Workspace>().unwrap(), cx);
            config::update(cx, |c| {
                let mut c = c.clone();
                // ssh takes no such host: a connection fails before one is started.
                c.insert(
                    "sshProfiles".into(),
                    json!([
                        {"id": "p1", "name": "build-box", "host": "-oNo", "user": "me"},
                        {"id": "p2", "name": "gpu", "host": "-oNo", "user": "me"},
                    ]),
                );
                c
            });
        });
        change(&view, cx, |ws, _, cx| ws.refresh_projects(cx));
        (view, cx)
    }

    /// The git there: [`API`] with a worktree on `fix/login`, trusted.
    fn git() -> Git {
        git_seen(Arc::default())
    }

    /// [`git`], which writes down what it is asked.
    fn git_seen(seen: Arc<std::sync::Mutex<Vec<String>>>) -> Git {
        let git = untrusted(seen);
        let root = PaneRoot { root: API.into(), reported: false };
        assert_eq!(git.trust(&root, None), Trust::Trusted(API.into()));
        git
    }

    /// [`git_seen`] before the user vouched for the repository.
    fn untrusted(seen: Arc<std::sync::Mutex<Vec<String>>>) -> Git {
        let run = move |call: &Call| {
            seen.lock().unwrap().push(call.args.join(" "));
            let trees = format!(
                "worktree {API}\0HEAD abc1234\0branch refs/heads/main\0\0\
                 worktree {API}.worktrees/fix-login\0HEAD abc1234\0branch refs/heads/fix/login\0\0"
            );
            let stdout = match () {
                _ if call.args.contains(&"--show-toplevel") => format!("{}\ntrue\n", call.cwd),
                _ if call.args.contains(&"--git-dir") => match call.cwd {
                    API => format!("{API}/.git\n").repeat(2),
                    _ => format!("{API}/.git/worktrees/fix-login\n{API}/.git\n"),
                },
                _ if call.args.contains(&"worktree") => trees,
                _ => String::new(),
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        };
        Git::on_server(Box::new(run), ServerTrust::open(None).on("me@b"), "p1")
    }

    fn link(link: Link, git: Option<Git>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| Servers::fake("p1", link, git, cx));
        cx.run_until_parked();
        shown(cx)
    }

    /// `says` of [`shown`] that is about a server or a worktree.
    fn has(lines: &[String], says: &str) -> bool {
        lines.iter().any(|line| line == says)
    }

    /// Whether the button `selector` is drawn. A pane whose program never started offers a "Try
    /// again" too, so its words alone say nothing.
    fn offers(selector: &str, cx: &mut VisualTestContext) -> bool {
        draw(cx);
        cx.debug_bounds(selector.to_owned().leak()).is_some()
    }

    /// The terminal of pane `pane` there.
    fn session(pane: PaneId) -> String {
        format!("4ejye77{pane}")
    }

    /// Lets the ssh that pane `pane` really started give up: it takes no such host, at a time of its
    /// own, which would end what a test says of the pane at any step.
    fn gives_up(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) {
        crate::workspace::projects::clone::tests::until(view, cx, |ws| {
            ws.ssh_panes.get(&pane).is_some_and(|ssh| ssh.ended.is_some())
        });
        change(view, cx, |ws, _, cx| {
            ws.ssh_panes.remove(&pane);
            ws.panes[&pane].view.update(cx, |view, _| view.pretend_silent());
        });
    }

    /// Pane `pane` connected, as its profile says now.
    fn runs(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) {
        gives_up(view, pane, cx);
        change(view, cx, |ws, _, cx| {
            let profiles = config::ssh_profiles(cx);
            let pane = ws.panes.get_mut(&pane).unwrap();
            pane.refusal = None;
            pane.ssh_connection = profile_connection(pane.launch.ssh.as_ref(), &profiles);
        });
    }

    /// A tab whose pane `pane` is on the server `profile` in `folder`, in the project in [`API`].
    fn there(pane: PaneId, profile: &str, folder: &str) -> Tab {
        let mut tab = tab(pane, &format!("claude {pane}"), "", None);
        tab.tree = json!({"type": "leaf", "id": format!("pane-{pane}"),
            "ssh": {"kind": "profile", "id": profile}, "sshFolder": folder,
            "sshSession": session(pane)});
        let own = ServerPlace::new("p1", API).unwrap().text();
        tab.place = Some(Place::here(&own, &own));
        tab
    }

    /// Nothing connects by itself. The row says how the connection stands and then the server's name;
    /// what git listed stays while it is away, in the next run too.
    #[gpui::test]
    fn the_rows_follow_the_connection(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, _, _| ws.sidebar.dragged = Some(400.0));
        let row = |state: &str| format!("build-box \u{b7} {state}");
        assert!(has(&shown(cx), &row("offline")), "{:?}", shown(cx));
        cx.update(|_, cx| assert_eq!(servers::link("p1", cx), Link::Off));
        assert!(has(&link(Link::Connecting, None, cx), &row("connecting\u{2026}")));
        let lines = link(Link::On, Some(git()), cx);
        assert!(has(&lines, "build-box") && has(&lines, "fix/login"), "{lines:?}");
        let lines = link(Link::Held, None, cx);
        assert!(has(&lines, &row("offline")) && has(&lines, "fix/login"), "{lines:?}");

        let ui = change(&view, cx, |ws, _, _| ws.session_state().1);
        let kept = last_listings(json!({"ui": ui}).as_object().unwrap());
        let rows = &kept[&ServerPlace::new("p1", API).unwrap().text()].rows;
        assert_eq!(
            rows.iter().filter_map(|row| row.branch.as_deref()).collect::<Vec<_>>(),
            ["main", "fix/login"]
        );
    }

    /// While it connected, the longer word pushed the server's name out of its project's row, in a
    /// sidebar of the usual width. It is cut there, and the tooltip has all of it.
    #[gpui::test]
    fn a_servers_state_is_cut_where_it_does_not_fit(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        let whole = "build-box \u{b7} connecting\u{2026}";
        let lines = link(Link::Connecting, None, cx);
        assert!(!has(&lines, whole), "it fits: the test checks nothing");
        assert!(lines.iter().any(|line| line.starts_with("build-b")), "{lines:?}");
        let row = cx.debug_bounds("project-api").expect("the project's row");
        let at = gpui::point(row.left() + px(90.0), row.center().y);
        let tip = crate::workspace::pulse::tests::tip_at(&view, at, cx).unwrap();
        assert!(tip.lines().any(|line| line == whole), "{tip}");
    }

    /// After a restart the agent's terminal was back on its server, and Git and Files beside it said
    /// that nothing was connected.
    #[gpui::test]
    fn git_and_files_go_along_with_a_terminal_that_logged_in(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![there(1, "p1", API)], cx);
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        runs(&view, 1, cx);
        change(&view, cx, |ws, window, cx| {
            let tab = crate::workspace::ShowSideTab { tab: "git".into() };
            ws.show_side_tab(&tab, window, cx)
        });
        let says = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).says())
        };
        // tmux takes the screen, or there is none and a shell is at its prompt.
        const TMUX: &str = "\x1b[?1049h";
        const NO_TMUX: &str = "\r\n[Trunkr] tmux not found on this server: this terminal is not \
                               kept.\r\nme@build:~/work/api$ claude\r\n\r\nWhat next?";
        let says_then = |then: &str, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                ws.ssh_panes.remove(&1);
                ws.panes.get_mut(&1).unwrap().logged_in = false;
                let pane = ws.panes[&1].view.clone();
                assert_eq!(pane.read(cx).output_tail(), None, "a pane that ran on has none");
                pane.read(cx).feed_output(b"\x1b[?1049l\x1b[2J\x1b[3J\x1b[Hme@build's password: ");
                ws.look_for_logins(cx);
                assert!(ws.servers_logged_in().is_empty(), "ssh still asks");
                pane.read(cx).feed_output(then.as_bytes());
                ws.look_for_logins(cx);
                // All it still shows is read now and then only: that takes a while.
                assert_eq!(ws.servers_logged_in().len(), usize::from(then == TMUX));
            });
            cx.executor().advance_clock(crate::pane::KEPT_LOOK);
            change(&view, cx, |ws, _, cx| {
                ws.look_for_logins(cx);
                assert_eq!(ws.servers_logged_in().len(), 1);
            });
            cx.run_until_parked();
            cx.update(|_, cx| servers::link("p1", cx))
        };
        let logs_in = |cx: &mut VisualTestContext| says_then(TMUX, cx);
        // No ssh starts for the host in these tests: it was tried.
        assert_eq!(says(cx), ["Not connected to build-box"]);
        assert!(matches!(says_then(NO_TMUX, cx), Link::Failed(_)), "nothing connects");
        link(Link::Off, None, cx);
        assert!(matches!(logs_in(cx), Link::Failed(_)), "nothing connects");
        // What needs an answer waits for a click, and does not deny the terminal beside it.
        let needs = Link::Failed(servers::LOGIN_NEEDED.into());
        link(needs, None, cx);
        assert_eq!(says(cx), ["Git and files are not connected yet"]);
        // The user's own Disconnect stands.
        link(Link::Held, None, cx);
        assert_eq!(logs_in(cx), Link::Held);
    }

    /// The git there with one branch, which makes a worktree in `work-1` and renames its branch. It
    /// answers nothing while the connection is `lost`.
    fn makes_worktrees(lost: Arc<AtomicBool>) -> Git {
        let made = std::sync::Mutex::new(None::<String>);
        let run = move |call: &Call| {
            let has = |arg: &str| call.args.contains(&arg);
            let id = "1".repeat(40);
            let mut made = made.lock().unwrap();
            let mut trees = format!("worktree {API}\0HEAD {id}\0branch refs/heads/main\0\0");
            if let Some(branch) = made.as_ref() {
                let new = format!("worktree {API}.worktrees/work-1\0HEAD {id}\0");
                trees += &format!("{new}branch refs/heads/{branch}\0\0");
            }
            let branch = |name: &str, here: bool| {
                let here = if here { "*" } else { " " };
                format!("refs/heads/{name}\0{here}\0{id}{}1\0\n", "\0".repeat(7))
            };
            let stdout = match () {
                _ if lost.load(SeqCst) => return Err(Failed::Spawn),
                _ if has("--show-toplevel") => format!("{}\ntrue\n", call.cwd),
                _ if has("--git-dir") && call.cwd != API => {
                    format!("{API}/.git/worktrees/work-1\n{API}/.git\n")
                }
                _ if has("--git-dir") => format!("{API}/.git\n").repeat(2),
                _ if has("--version") => return Err(Failed::NoFolder),
                _ if has("add") => {
                    *made = Some("work-1".into());
                    String::new()
                }
                _ if has("-m") => {
                    *made = call.args.last().map(|name| (*name).to_owned());
                    String::new()
                }
                // No branch follows another.
                _ if has("--get") => return Ok(Output { code: 1, ..Output::default() }),
                _ if has("worktree") => trees,
                _ if has("--verify") => id,
                _ if has("for-each-ref") => {
                    let new = made.as_ref().map(|name| branch(name, call.cwd != API));
                    branch("main", call.cwd == API) + &new.unwrap_or_default()
                }
                _ => String::new(),
            };
            Ok::<_, Failed>(Output { stdout, ..Output::default() })
        };
        let git = Git::on_server(Box::new(run), ServerTrust::open(None).on("me@b"), "p1");
        let root = PaneRoot { root: API.into(), reported: false };
        assert_eq!(git.trust(&root, None), Trust::Trusted(API.into()));
        git
    }

    /// The tab Git went on saying that the folder is not trusted, up to ten seconds after the yes.
    #[gpui::test]
    fn a_project_the_user_vouched_for_shows_in_the_tab_git_at_once(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        link(Link::On, Some(untrusted(Arc::default())), cx);
        click("project-api", cx);
        change(&view, cx, |ws, window, cx| {
            let tab = crate::workspace::ShowSideTab { tab: "git".into() };
            ws.show_side_tab(&tab, window, cx)
        });
        let says = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).says())
        };
        assert_eq!(says(cx), ["Git is off here"]);
        click("button:git-trust", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(says(cx), [""; 0], "it has its changes, of which there are none");
    }

    /// The dialog of a new worktree there while only `agent` is installed, Enter pressed in it, and
    /// what its name's field said before.
    fn new_work<'a>(
        agent: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, String, &'a mut VisualTestContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        link(Link::On, Some(makes_worktrees(Arc::default())), cx);
        cx.update(|_, cx| Servers::fake_agents("p1", &[agent], cx));
        cx.run_until_parked();
        change(&view, cx, |ws, window, cx| ws.new_worktree("api", window, cx));
        let lines = shown(cx);
        assert!(has(&lines, "/home/me/work/api.worktrees/work-1"), "{lines:?}");
        let field =
            ["Named by its agent", "Branch name"].into_iter().find(|says| has(&lines, says));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        (view, field.unwrap_or_default().to_owned(), cx)
    }

    /// Nobody hears what another agent there works on, so it names no worktree: its branch does.
    #[gpui::test]
    fn a_worktree_there_goes_by_its_branch(cx: &mut TestAppContext) {
        let (_view, field, cx) = new_work("codex", cx);
        assert_eq!(field, "Branch name");
        let lines = shown(cx);
        assert!(has(&lines, "work-1"), "{lines:?}");
        assert!(!has(&lines, trunkr_core::projects::NEW_WORK), "{lines:?}");
    }

    /// A Claude Code there tells what it works on in its terminal's title: that is its pane's name,
    /// its worktree's and the branch's, as here. What it ended with is not the next one's.
    #[gpui::test]
    fn claude_code_there_names_its_pane_and_worktree(cx: &mut TestAppContext) {
        let (view, field, cx) = new_work("claude", cx);
        assert_eq!(field, "Named by its agent");
        assert!(has(&shown(cx), trunkr_core::projects::NEW_WORK), "{:?}", shown(cx));
        crate::workspace::projects::clone::tests::until(&view, cx, |ws| ws.active != 1);
        let pane = cx.update(|_, cx| view.read(cx).active);
        gives_up(&view, pane, cx);
        let titled = |title: &str, cx: &mut VisualTestContext| {
            let title = Some(title.to_owned());
            change(&view, cx, |ws, _, cx| {
                ws.panes[&pane].view.update(cx, |view, cx| view.titled(title, cx))
            });
            cx.run_until_parked();
        };
        let is = |info: trunkr_pulse::PulseInfo, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                ws.panes[&pane].view.update(cx, |view, cx| view.set_status(info, cx))
            });
            cx.run_until_parked();
        };
        let says = |line: &str, cx: &mut VisualTestContext| {
            is(trunkr_pulse::parse_pulse_osc(&format!("trunkr;{line}")).unwrap(), cx);
        };
        let (ready, works) =
            (r#"{"k":"ready","label":"Ready"}"#, r#"{"k":"thinking","label":"Working"}"#);
        let name = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).pane_label(pane, cx).to_string())
        };
        // Nobody says yet that this is Claude Code's.
        titled("\u{2733} Some program", cx);
        assert_eq!(name(cx), "Claude Code");
        titled("\u{2733} Claude Code", cx);
        says(ready, cx);
        says(works, cx);
        assert_eq!(name(cx), "Claude Code");
        // Without its mark it may be the shell's.
        let (bare, marked) = ("Fix the\u{202e} login", "\u{2733} Fix the\u{202e} login");
        titled(bare, cx);
        assert_eq!(name(cx), "Claude Code");
        titled(marked, cx);
        assert_eq!(name(cx), "Fix the login");
        let lines = shown(cx);
        assert!(has(&lines, "Fix the login"), "{lines:?}");
        assert!(!has(&lines, trunkr_core::projects::NEW_WORK), "{lines:?}");
        let branch = |cx: &mut VisualTestContext| {
            let git = cx.update(|_, cx| servers::git("p1", cx));
            git.branches(API).unwrap().all.last().unwrap().name.clone()
        };
        let named = |ws: &Workspace| ws.projects.kept.topics[0].1.branch.is_none();
        crate::workspace::projects::clone::tests::until(&view, cx, named);
        assert_eq!(branch(cx), "fix-the-login");

        // An Esc ends the turn, or denies what it asks for, and the conversation goes on.
        for turn in [works, r#"{"k":"input","label":"Needs input"}"#] {
            says(turn, cx);
            let after = cx.update(|_, cx| {
                let pulse = view.read(cx).panes[&pane].view.read(cx).pulse();
                trunkr_pulse::status_after_key(b"\x1b", pulse)
            });
            is(after.expect("an Esc ends it"), cx);
            assert_eq!(name(cx), "Fix the login", "{turn}");
        }
        says(works, cx);
        assert_eq!(name(cx), "Fix the login");

        // Another conversation: the title still says the one before, until it has its own.
        says(r#"{"k":"idle","label":"Idle"}"#, cx);
        says(ready, cx);
        says(works, cx);
        for title in [bare, marked, "Write the tests"] {
            titled(title, cx);
            assert_eq!(name(cx), "Claude Code", "{title}");
        }
        titled("\u{2802} Write the tests", cx);
        assert_eq!(name(cx), "Write the tests");

        // Without tmux it reports its state to the terminal itself, and leaves the mark out.
        let reports = |state: &str, title: &str, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                ws.panes[&pane].view.update(cx, |view, cx| view.hear(state, title, cx))
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
        let at_prompt = "me@build-box: ~/api";
        says(r#"{"k":"idle","label":"Idle"}"#, cx);
        reports("", at_prompt, cx);
        says(ready, cx);
        says(works, cx);
        reports("state=working:app=claude-code", at_prompt, cx);
        assert_eq!(name(cx), "Claude Code", "the shell's title is no topic");
        titled("Claude Code", cx);
        assert_eq!(name(cx), "Claude Code");
        titled("Write the docs", cx);
        assert_eq!(name(cx), "Write the docs");
        says(r#"{"k":"done","label":"Done"}"#, cx);
        titled(at_prompt, cx);
        assert_eq!(name(cx), "Write the docs", "it may be gone, and the shell be back");
        let kept = cx.update(|_, cx| view.read(cx).projects.kept.topics[0].1.name.clone());
        assert_eq!(kept.as_deref(), Some("Fix the login"), "the first one names the worktree");
        // The user's own name stands.
        change(&view, cx, |ws, _, cx| ws.rename_pane(pane, "Mine", cx));
        titled("\u{2733} Search", cx);
        assert_eq!(name(cx), "Mine");
    }

    /// WHEN the connection is lost just as the dialog opens THEN it says so and Try again asks once
    /// more, and it asks by itself once the server is back.
    #[gpui::test]
    fn a_new_worktree_asks_a_server_that_was_gone_again(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        let lost = Arc::new(AtomicBool::new(false));
        link(Link::On, Some(makes_worktrees(lost.clone())), cx);
        lost.store(true, SeqCst);
        change(&view, cx, |ws, window, cx| ws.new_worktree("api", window, cx));
        let again = "button:worktree-again";
        assert!(offers(again, cx), "{:?}", shown(cx));
        click(again, cx);
        assert!(offers(again, cx), "still no answer, and no way on");
        // It is back, and the connection is told of.
        lost.store(false, SeqCst);
        let lines = link(Link::On, None, cx);
        assert!(has(&lines, "main") && !offers(again, cx), "{lines:?}");
    }

    /// A click on the project connects its server; one the user disconnected stays so until they
    /// connect it.
    #[gpui::test]
    fn a_click_connects_unless_it_was_disconnected(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        let now = |cx: &mut VisualTestContext| cx.update(|_, cx| servers::link("p1", cx));
        click("project-api", cx);
        assert!(matches!(now(cx), Link::Failed(_)), "{:?}", now(cx));
        let lines = shown(cx);
        assert!(has(&lines, "Connect"), "{lines:?}");
        link(Link::Held, None, cx);
        click("project-api", cx);
        assert_eq!(now(cx), Link::Held);
        cx.update(|_, cx| assert!(view.read(cx).on_empty_place()));
    }

    /// The menu of such a project: its connection and its server, and nothing that needs a folder of
    /// this device. Agents a login shell there does not find are greyed out.
    #[gpui::test]
    fn the_menu_of_a_project_on_a_server(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        link(Link::On, Some(git()), cx);
        let menu = |id: &'static str, cx: &mut VisualTestContext| -> Vec<(String, bool)> {
            let items = change(&view, cx, |ws, _, cx| ws.workspace_menu_items(id, cx));
            items.iter().filter_map(read).collect()
        };
        let api = menu("api", cx);
        let on = |label: &str| api.iter().any(|(is, off)| is == label && !off);
        for label in [
            "Terminal on build-box",
            "New worktree\u{2026}",
            "Disconnect Git and files",
            "Change server\u{2026}",
            "Project note\u{2026}",
        ] {
            assert!(on(label), "{label}: {api:?}");
        }
        assert!(
            api.contains(&("Library\u{2026}".into(), true)),
            "nothing of it goes there: {api:?}"
        );
        for label in ["Change folder\u{2026}", "Open folder"] {
            assert!(!api.iter().any(|(is, _)| is == label), "{label}: {api:?}");
        }
        link(Link::Held, None, cx);
        let api = menu("api", cx);
        assert!(api.contains(&("Connect".into(), false)), "{api:?}");
        assert!(!api.iter().any(|(is, _)| is.starts_with("New worktree")), "{api:?}");
        // One whose server this device does not know can only be put on another one.
        let gone = menu("gone", cx);
        assert!(gone.contains(&("Pick a server\u{2026}".into(), false)), "{gone:?}");
        assert!(gone.contains(&("Terminal".into(), true)), "{gone:?}");

        cx.update(|_, cx| Servers::fake_agents("p1", &["codex"], cx));
        let agents = change(&view, cx, |ws, _, cx| {
            let place = ws.projects.built[0].folder.clone();
            ws.agent_items(Some(&Place::here(&place, &place)), cx)
        });
        let agents: Vec<_> = agents.iter().filter_map(read).collect();
        let rows = [("Codex".to_owned(), false), ("Others\u{2026}".to_owned(), false)];
        assert_eq!(agents, rows, "what it lacks is behind one row");
    }

    /// The label of a menu's row, and whether it is greyed out.
    fn read(item: &trunkr_ui::MenuItem) -> Option<(String, bool)> {
        match item {
            trunkr_ui::MenuItem::Item { label, disabled, .. } => {
                Some((label.to_string(), *disabled))
            }
            trunkr_ui::MenuItem::Submenu { label, .. } => Some((label.to_string(), false)),
            _ => None,
        }
    }

    /// What runs on there is said where the server cannot be told to end it. A pane whose shell never
    /// began has nothing that could.
    #[gpui::test]
    fn a_closed_pane_says_what_runs_on(cx: &mut TestAppContext) {
        let tabs = vec![there(1, "p1", API), there(2, "p1", API), tab(3, "3", "/elsewhere", None)];
        let (view, cx) = on_a_server(tabs, cx);
        runs(&view, 1, cx);
        runs(&view, 2, cx);
        change(&view, cx, |ws, window, cx| {
            ws.panes.get_mut(&1).unwrap().refusal = Some("no".into());
            ws.close_pane(1, window, cx);
        });
        assert_eq!(still_running(cx), [""; 0]);
        change(&view, cx, |ws, window, cx| ws.close_pane(2, window, cx));
        assert_eq!(still_running(cx), ["Still running on build-box until you connect"]);
        let to_end = cx.update(|_, cx| Servers::to_end("p1", cx));
        assert_eq!(to_end, [session(1), session(2)], "they end once it is connected");
    }

    fn still_running(cx: &mut VisualTestContext) -> Vec<String> {
        shown(cx).into_iter().filter(|line| line.starts_with("Still running")).collect()
    }

    /// A pane in a window of its own closes with its tab, and what runs in it there does as well.
    #[gpui::test]
    fn a_closed_tab_ends_what_runs_in_its_torn_off_panes(cx: &mut TestAppContext) {
        let mut both = there(1, "p1", API);
        let leaves = [both.tree.clone(), there(2, "p1", API).tree];
        both.tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": leaves});
        let (view, cx) = on_a_server(vec![both, tab(3, "3", "/elsewhere", None)], cx);
        runs(&view, 1, cx);
        runs(&view, 2, cx);
        crate::workspace::tearoff::tests::tear_off(&view, 2, cx);
        change(&view, cx, |ws, window, cx| ws.close_tab_at(0, window, cx));
        cx.update(|_, cx| assert!(!view.read(cx).panes.contains_key(&2)));
        let said = still_running(cx);
        assert!(said.iter().all(|line| line == "Still running on build-box until you connect"));
        assert!(!said.is_empty());
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [session(1), session(2)]);
    }

    /// WHEN two panes are on one terminal of a server (a saved tab opened twice) THEN it ends with the
    /// last of them.
    #[gpui::test]
    fn a_terminal_two_panes_are_on_ends_with_the_last(cx: &mut TestAppContext) {
        let mut again = there(2, "p1", API);
        again.tree["sshSession"] = json!(session(1));
        let tabs = vec![there(1, "p1", API), again, tab(3, "3", "/elsewhere", None)];
        let (view, cx) = on_a_server(tabs, cx);
        runs(&view, 1, cx);
        runs(&view, 2, cx);
        change(&view, cx, |ws, window, cx| ws.close_pane(1, window, cx));
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [""; 0], "the other one is on it");
        change(&view, cx, |ws, window, cx| ws.close_pane(2, window, cx));
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [session(1)]);
    }

    /// Closed while the server could not be told, and opened again: nothing ends it any more.
    #[gpui::test]
    fn a_terminal_that_is_back_in_a_tab_is_not_ended(cx: &mut TestAppContext) {
        let tabs = vec![there(1, "p1", API), tab(3, "3", "/elsewhere", None)];
        let (view, cx) = on_a_server(tabs, cx);
        runs(&view, 1, cx);
        change(&view, cx, |ws, window, cx| ws.close_tab_at(0, window, cx));
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [session(1)]);
        change(&view, cx, |ws, window, cx| {
            ws.reopen_tab(&crate::workspace::ReopenTab, window, cx);
            assert!(ws.has_terminal("p1", &session(1)));
        });
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [""; 0]);
    }

    /// Its profile leads to another machine by now, or is gone: no server is told to end what it does
    /// not have, and the user hears where it runs on.
    #[gpui::test]
    fn a_pane_on_a_server_of_before_says_that_it_runs_on(cx: &mut TestAppContext) {
        let tabs = vec![there(1, "p1", API), there(2, "p1", API), tab(3, "3", "/elsewhere", None)];
        let (view, cx) = on_a_server(tabs, cx);
        runs(&view, 1, cx);
        runs(&view, 2, cx);
        let profiles = |list: Value, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                config::update(cx, |c| {
                    let mut c = c.clone();
                    c.insert("sshProfiles".into(), list);
                    c
                })
            });
            cx.run_until_parked();
        };
        profiles(json!([{"id": "p1", "name": "new-box", "host": "-oNo", "user": "you"}]), cx);
        link(Link::On, None, cx);
        change(&view, cx, |ws, window, cx| ws.close_pane(1, window, cx));
        assert_eq!(still_running(cx), ["Still running on me@-oNo"]);
        assert_eq!(cx.update(|_, cx| Servers::to_end("p1", cx)), [""; 0]);
        profiles(json!([]), cx);
        change(&view, cx, |ws, window, cx| ws.close_pane(2, window, cx));
        let said = still_running(cx);
        assert!(!said.is_empty() && said.iter().all(|line| line == "Still running on me@-oNo"));
        assert_eq!(change(&view, cx, |ws, _, _| ws.messages().len()), 2);
    }

    /// A worktree there goes only once its terminals ended: git would remove the folder under an agent
    /// at work, and its tab is what knows the terminal.
    #[gpui::test]
    fn a_worktree_stays_while_a_terminal_in_it_does_not_end(cx: &mut TestAppContext) {
        let fix = format!("{API}.worktrees/fix-login");
        let [own, place] = [API, &fix].map(|at| ServerPlace::new("p1", at).unwrap().text());
        let mut agent = there(2, "p1", &fix);
        agent.place = Some(Place::here(&own, &place));
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None), agent], cx);
        let asked = Arc::<std::sync::Mutex<Vec<String>>>::default();
        let removals = |seen: &std::sync::Mutex<Vec<String>>| {
            let seen = seen.lock().unwrap();
            seen.iter().filter(|line| line.contains("worktree remove")).count()
        };
        // Connected, but tmux does not answer: no line is behind it.
        link(Link::On, Some(git_seen(asked.clone())), cx);
        runs(&view, 2, cx);
        change(&view, cx, |ws, window, cx| ws.ask_remove_worktree("api", &place, window, cx));
        let asks = "Remove worktree \u{201c}fix/login\u{201d}?";
        assert!(has(&shown(cx), asks), "{:?}, {:?}", shown(cx), asked.lock().unwrap());
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let lines = shown(cx);
        assert!(has(&lines, "A terminal in it did not end"), "{lines:?}");
        let said = cx.update(|_, cx| view.read(cx).messages.stack.visible()[0].id);
        assert!(offers(&format!("button:message-action-{said}"), cx), "{lines:?}");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.panes.contains_key(&2) && !ws.is_removing(&place));
            assert_eq!(Servers::to_end("p1", cx), [""; 0], "its pane is open");
        });
        assert_eq!(removals(&asked), 0);
        // Said over a question that was up while the connection went.
        change(&view, cx, |ws, window, cx| ws.ask_remove_worktree("api", &place, window, cx));
        link(Link::Off, None, cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(has(&shown(cx), "Not removed. Not connected"), "{:?}", shown(cx));
        cx.update(|_, cx| assert!(view.read(cx).panes.contains_key(&2)));
        assert_eq!(removals(&asked), 0);
    }

    /// "Change server…" opens on the folder the project is in and says why its server is not there; one
    /// whose server is unknown here has none picked.
    #[gpui::test]
    fn the_server_of_a_project_is_picked_anew(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, window, cx| ws.pick_project_server("api", window, cx));
        assert_eq!(title(&view, cx).as_deref(), Some("Change server"));
        let lines = shown(cx);
        assert!(has(&lines, API) && offers("button:server-folder-again", cx), "{lines:?}");
        assert!(offers("button:dialog-close", cx), "no \u{d7}");
        cx.update(|_, cx| {
            let chosen: Vec<_> = view.read(cx).servers_in_use().collect();
            assert_eq!(chosen, ["p1"], "its server may go while the card is up");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).servers_in_use().count(), 0));
        change(&view, cx, |ws, window, cx| ws.pick_project_server("gone", window, cx));
        assert!(has(&shown(cx), "Add a server\u{2026}"), "{:?}", shown(cx));
    }

    /// The note goes to the server with the pane that starts there, which is in no list yet then.
    #[gpui::test]
    fn a_new_pane_takes_the_project_note_along(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![there(1, "p1", API)], cx);
        let taken = |cx: &mut VisualTestContext| {
            view.update(cx, |ws, cx| {
                ws.panes.remove(&1);
                ws.note_of_pane(1, cx).expect("a project").text
            })
        };
        assert_eq!(taken(cx).as_deref(), Some(""), "the file of a note that is gone goes too");
        cx.update(|_, cx| {
            let by = workspace_about::Changed::by_user(1);
            config::update(cx, |c| workspace_about::set(c, "api", "Never on a Friday.", &by))
        });
        assert!(taken(cx).unwrap().contains("Never on a Friday."));
    }

    /// "Folder on a server" has the servers, connects the one that is clicked and says of it what is
    /// in the way, each with a way on.
    #[gpui::test]
    fn a_new_project_says_what_keeps_its_server_away(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, window, cx| ws.add_server_project(&AddServerProject, window, cx));
        let lines = shown(cx);
        for says in ["Add project", "gpu", "me@-oNo", "Add a server\u{2026}"] {
            assert!(has(&lines, says), "no {says}: {lines:?}");
        }
        let in_use = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).servers_in_use().collect::<Vec<_>>())
        };
        click("server-row-0", cx);
        assert_eq!(in_use(cx), ["p1"]);
        assert!(has(&link(Link::Connecting, None, cx), "Connecting to build-box\u{2026}"));
        assert!(offers("button:server-folder-stop", cx));
        let denied = "me@box: Permission denied (publickey,password).";
        let lines = link(Link::Failed(denied.into()), None, cx);
        assert!(has(&lines, "Login failed: check the user and the password"), "{lines:?}");
        assert!(
            offers("button:server-folder-edit", cx) && offers("button:server-folder-again", cx)
        );
        let missing = "No Claude Code found there";
        cx.update(|_, cx| Servers::fake_agents("p1", &["codex"], cx));
        assert!(!has(&shown(cx), missing), "nobody is connected to it");
        assert!(has(&link(Link::On, Some(git()), cx), missing), "{:?}", shown(cx));
        assert!(offers("button:server-folder-seek", cx));
        cx.update(|_, cx| Servers::fake_agents("p1", &["claude"], cx));
        cx.run_until_parked();
        assert!(has(&shown(cx), "Agents there use the login they have on build-box"));
        click("button:server-folder-other", cx);
        assert_eq!(in_use(cx), [""; 0]);
        assert!(has(&shown(cx), "Add a server\u{2026}") && !has(&shown(cx), "Folder"));
        click("server-row-0", cx);
        link(Link::Connecting, None, cx);
        click("button:server-folder-stop", cx);
        assert_eq!(in_use(cx), [""; 0]);
        assert!(has(&shown(cx), "Add a server\u{2026}"));
        cx.update(|_, cx| assert_eq!(servers::link("p1", cx), Link::Held));
        // A connection that was on its way before stays: somebody else waits for it.
        cx.simulate_keystrokes("escape");
        link(Link::Connecting, None, cx);
        change(&view, cx, |ws, window, cx| ws.add_server_project(&AddServerProject, window, cx));
        click("server-row-0", cx);
        link(Link::Connecting, None, cx);
        click("button:server-folder-stop", cx);
        assert_eq!(in_use(cx), [""; 0]);
        cx.update(|_, cx| assert_eq!(servers::link("p1", cx), Link::Connecting));
    }

    /// Without a server the form of one is there at once. Saved, it is the one that is picked.
    #[gpui::test]
    fn the_first_server_is_added_on_the_way(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, window, cx| ws.add_server_project(&AddServerProject, window, cx));
        let lines = shown(cx);
        assert!(has(&lines, "Host") && has(&lines, "Add server"), "{lines:?}");
        cx.simulate_input("shop.example");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let saved = cx.update(|_, cx| config::ssh_profiles(cx));
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["host"], json!("shop.example"));
        let lines = shown(cx);
        assert!(has(&lines, "Folder") && !has(&lines, "Host"), "{lines:?}");
    }

    /// In a low window the form scrolls and the buttons stay in view.
    #[gpui::test]
    fn a_low_window_has_the_dialogs_buttons_in_view(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        cx.simulate_resize(size(px(900.0), px(420.0)));
        change(&view, cx, |ws, window, cx| ws.add_server_project(&AddServerProject, window, cx));
        assert!(has(&shown(cx), "Host"));
        let add = cx.debug_bounds("button:add-add").unwrap();
        assert!(add.bottom() < px(380.0), "{add:?}");
    }

    /// Another server for a project: its entries, its tabs and their places go along, a worktree
    /// beside it too. The panes start there only once the user says so.
    #[gpui::test]
    fn a_project_goes_to_another_server(cx: &mut TestAppContext) {
        let fix = format!("{API}.worktrees/fix-login");
        let (view, cx) = on_a_server(vec![there(1, "p1", API), there(2, "p1", &fix)], cx);
        let to = ServerPlace::new("p2", "/srv/api").unwrap();
        change(&view, cx, |ws, window, cx| ws.put_project_there("api", &to, window, cx));
        assert_eq!(title(&view, cx).as_deref(), Some("Restart panes in the new folder?"));
        let at = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let panes =
                    [1, 2].map(|pane| ws.panes[&pane].launch.server_place().unwrap().text());
                (ws.place_of_tab(0).unwrap().project, panes)
            })
        };
        let old = [format!("ssh:p1:{API}"), format!("ssh:p1:{fix}")];
        assert_eq!(at(cx), ("ssh:p2:/srv/api".to_owned(), old));
        let entry = cx.update(|_, cx| config::list(cx, "workspaces")[0].clone());
        assert_eq!(entry["server"], json!({"profile": "p2", "folder": "/srv/api"}));
        assert_eq!(entry.get("rootCwd").and_then(Value::as_str), Some(""));

        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let new = ["ssh:p2:/srv/api", "ssh:p2:/srv/api.worktrees/fix-login"].map(String::from);
        assert_eq!(at(cx).1, new);
    }

    #[test]
    fn a_folder_goes_to_its_disk_and_back() {
        let text = "ssh:p1:/srv/a b";
        let (disk, path) = on_disk(text);
        assert_eq!((&disk, path.as_str()), (&Disk::Server("p1".into()), "/srv/a b"));
        assert_eq!(from_disk(&disk, &path).as_deref(), Some(text));
        assert_eq!(from_disk(&disk, "/srv/../x"), None);
        assert_eq!(on_disk("/srv/a"), (Disk::Here, "/srv/a".to_owned()));
        assert_eq!(from_disk(&Disk::Here, "C:/x").as_deref(), Some("C:/x"));
    }

    /// The agents found there come first, with the command that was found; until somebody looked
    /// none is said to be missing.
    #[test]
    fn the_agents_a_server_has_come_first() {
        let there = |found: &[&str]| -> Vec<(&str, Option<&str>)> {
            let found: Vec<String> = found.iter().map(|&command| command.to_owned()).collect();
            agents_there(Some(&found)).into_iter().map(|(def, at)| (def.id, at)).collect()
        };
        let some = there(&["codex", "opencode"]);
        assert_eq!(some.len(), AGENTS.len());
        assert_eq!(some[..2], [("codex", Some("codex")), ("opencode", Some("opencode"))]);
        assert!(some[2..].iter().all(|(_, command)| command.is_none()), "{some:?}");
        assert!(agents_there(None).iter().all(|(_, command)| command.is_some()));
        // One that needs a second program is there only with it.
        if let Some(def) = AGENTS.iter().find(|def| def.needs.is_some()) {
            let (command, needs) = (def.commands[0].to_owned(), def.needs.unwrap().to_owned());
            assert_eq!(command_of(def, std::slice::from_ref(&command)), None);
            assert_eq!(command_of(def, &[command, needs]), Some(def.commands[0]));
        }
    }

    #[test]
    fn a_row_says_how_its_server_is_reached() {
        let there = |link| There { name: Some("build-box".into()), to: "me@b".into(), link };
        let row = |state: &str| format!("build-box \u{b7} {state}");
        let again = Link::Retry { at: std::time::Instant::now() };
        for live in [false, true] {
            assert_eq!(there(Link::On).says(live), "build-box");
            assert_eq!(there(Link::Connecting).says(live), row("connecting\u{2026}"));
            assert_eq!(there(again.clone()).says(live), row("reconnecting\u{2026}"));
        }
        // No word that a terminal running there would contradict.
        for link in [Link::Off, Link::Held, Link::Failed("No".into())] {
            assert_eq!(there(link.clone()).says(false), row("offline"));
            assert_eq!(there(link.clone()).says(true), "build-box");
            assert!(there(link).why().is_some());
        }
        let refused = "ssh: connect to host build-box port 22: Connection refused";
        let why = there(Link::Failed(refused.into())).why();
        assert_eq!(why, Some(("Not reachable".into(), Some(refused.into()))));
        assert_eq!(there(Link::On).folder("/srv/api"), "me@b \u{b7} /srv/api");
        assert_eq!(there(Link::On).place("/srv/api"), "build-box \u{b7} /srv/api");
    }

    /// A project may be a server's whole disk. What git lists there is taken in like any other's, and
    /// later looks go on.
    #[gpui::test]
    fn a_project_on_a_servers_root_folder_is_looked_at(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![tab(1, "1", "/elsewhere", None)], cx);
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut c = c.clone();
                c["workspaces"][0]["server"]["folder"] = "/".into();
                c
            });
        });
        change(&view, cx, |ws, _, cx| ws.refresh_projects(cx));
        link(Link::On, Some(git()), cx);
        for _ in 0..2 {
            change(&view, cx, |ws, _, cx| ws.look_at_project("ssh:p1:/", true, cx));
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.projects.listings.is_empty(), "nothing of the look was taken in");
        });
    }

    /// The open saved tab "API" of the project on p1.
    fn saved_there() -> Tab {
        let mut open = there(1, "p1", API);
        open.workspace_id = Some("api".into());
        open.open_root = Some(ServerPlace::new("p1", API).unwrap().text());
        open.title = "API".into();
        open
    }

    /// "Change server…" answered with "Later": the panes stay for now, and the saved tab is on the new
    /// server whatever changes in its open tab. Once the panes restarted there, it follows them.
    #[gpui::test]
    fn a_saved_tab_stays_on_the_new_server_after_later(cx: &mut TestAppContext) {
        let (view, cx) = on_a_server(vec![saved_there()], cx);
        let saved = |cx: &mut VisualTestContext| {
            let leaf = cx.update(|_, cx| config::list(cx, "workspaces")[0]["tree"].clone());
            [leaf["ssh"]["id"].clone(), leaf["sshFolder"].clone()]
        };
        let renamed = |name: &'static str, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                ws.tabs.rename_tab(0, name);
                cx.notify();
            });
        };
        change(&view, cx, |ws, _, cx| ws.commit_layouts(cx));
        renamed("One", cx);
        assert_eq!(saved(cx), [json!("p1"), json!(API)]);
        let to = ServerPlace::new("p2", "/srv/api").unwrap();
        change(&view, cx, |ws, window, cx| ws.put_project_there("api", &to, window, cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        renamed("Two", cx);
        assert_eq!(saved(cx), [json!("p2"), json!("/srv/api")]);
        let on = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).tabs.tab(0).unwrap().open_root.clone())
        };
        assert_eq!(on(cx), Some(ServerPlace::new("p1", API).unwrap().text()), "they run on there");
        change(&view, cx, |ws, _, cx| ws.opened_there(&to.text(), cx));
        assert_eq!(on(cx), Some(to.text()));
    }

    /// The app was started again with a saved tab of a server's project open; the project is removed
    /// and brought back with Undo: the tab is its saved one again.
    #[gpui::test]
    fn an_open_saved_tab_on_a_server_is_its_projects_again_after_undo(cx: &mut TestAppContext) {
        use trunkr_core::session::{restore, snapshot};
        let config = json!({
            "workspaces": [{"id": "api", "name": "API", "rootCwd": "",
                "server": {"profile": "p1", "folder": API}}],
            "lastLayout": snapshot(&[saved_there()], 0),
        });
        let open = restore(config.as_object().unwrap()).unwrap().tabs.remove(0);
        let (view, cx) = on_a_server(vec![open], cx);
        let of = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).tabs.tab(0).unwrap().workspace_id.clone())
        };
        change(&view, cx, |ws, window, cx| ws.remove_project(&["api".into()], window, cx));
        assert_eq!(of(cx), None);
        let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no word of it");
        click(&format!("button:message-action-{id}"), cx);
        assert_eq!(of(cx).as_deref(), Some("api"));
    }

    /// A terminal of this device moved into a saved tab of a server's project: closed and opened
    /// again, it is where it was, and not in a folder of the server.
    #[gpui::test]
    fn a_pane_of_this_device_in_a_servers_saved_tab_keeps_its_folder(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        // Not there, so no shell starts in it.
        let own = root.path().join("shop").to_string_lossy().into_owned();
        let mut open = saved_there();
        open.tree = json!({"type": "leaf", "id": "pane-1", "cwd": own});
        let (view, cx) = on_a_server(vec![open, there(2, "p1", API)], cx);
        change(&view, cx, |ws, _, cx| ws.commit_layouts(cx));
        change(&view, cx, |ws, window, cx| {
            ws.tabs.rename_tab(0, "One");
            ws.commit_layouts(cx);
            ws.close_tab_at(0, window, cx);
        });
        cx.update(|_, cx| {
            assert_eq!(config::list(cx, "workspaces")[0]["tree"]["cwd"], json!(own));
        });
        change(&view, cx, |ws, window, cx| ws.open_or_focus("api", window, cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tabs.tab_of_workspace("api").expect("it did not open");
            let pane = ws.panes_in_tab(index)[0];
            assert_eq!(ws.tabs.leaf(pane).unwrap()["cwd"], json!(own));
        });
    }
}
