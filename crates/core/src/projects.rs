//! Projects, worked out from the saved workspaces of the config and never stored: the entries on
//! one folder are one project, its checkouts are that folder and the worktrees git lists for it.
//! Devices on an older version go on reading and writing the same list. Here too: which checkout
//! an open tab belongs to ([`place_of`]), and what a tab's panes take from its project.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::agent_tools::title_pane_name;
use crate::browser_pane::needs_no_shell;
use crate::command_name::without_keys;
use crate::home::{inside, path_key, same_path};
use crate::js::js_truthy;
use crate::pane_names::{clamp_agent_pane_name, is_first_name};
use crate::path_links::{effective_path, is_under, set_path_link, ws_link_key};
use crate::server_place::ServerPlace;
use crate::session::Conversation;
use crate::sftp::visible_name;
use crate::shell::PaneLaunch;
use crate::sidebar::Folds;
use crate::tree::{Node, all_leaves, normalize_tree};
use crate::workspace_about;
use crate::workspaces::{self, is_hidden, is_pinned, saved_panes};

mod add;
mod called;
mod drafts;
mod server;
pub mod setup;

pub use add::{
    A_FOLDER, Candidate, CloneAddress, NO_FILES, OFFERED, clone_address, folder_candidates,
    folder_name_problem, free_folder, has_no_files, is_path_text, matching, own_git,
    parent_of_newest, save_entry, usual_folder,
};
pub(crate) use called::PROJECT_NAME;
pub use called::{
    folder_name, leads_new, named_by_folder, names, project_name, rename_project, rename_tab,
};
pub use drafts::{
    Draft, Drafts, Left, begins_here, clear_draft, drafts_folders, is_something, make_again,
    make_draft, suggested_name, was_draft,
};
pub use server::{KEPT as KEPT_WORKTREES, commit_there, last_listings, move_to_server, to_keep};
pub use setup::Setup;

type Config = Map<String, Value>;

/// What git said about a project's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitState {
    /// Not asked yet, or no answer in time.
    Unknown,
    /// No repository, or a folder inside one that is not its root.
    Folder,
    /// A repository the user has not trusted: nothing more was asked.
    Untrusted,
    /// Its git files point outside of it.
    Unsafe,
    Repo,
}

/// A folder the user added, with every saved workspace on it.
#[derive(Clone, Debug)]
pub struct Project {
    /// The first entry's id. It changes when that entry goes, so whoever keeps a project keeps
    /// all of [`Project::entries`].
    pub id: String,
    pub name: String,
    /// On this device, after its path links; of one on a server the [`ServerPlace::text`], as the
    /// folders of its checkouts are.
    pub folder: String,
    pub hidden: bool,
    pub git: GitState,
    /// Never empty; the first is the project's own folder.
    pub checkouts: Vec<Checkout>,
    /// The ids of all its entries, the lead first.
    pub entries: Vec<String>,
}

impl Project {
    /// Its folder on the server it is on; `None`: it is on this device.
    pub fn server(&self) -> Option<ServerPlace> {
        ServerPlace::of_text(&self.folder)
    }

    /// Its folder on a server is no repository now. That may pass: a disk that is not mounted yet, or a
    /// git that did not start, reads the same.
    fn may_be_away(&self) -> Option<ServerPlace> {
        self.server().filter(|_| self.git == GitState::Folder)
    }
}

/// One working folder of a project: its own, or one of the repository's worktrees.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checkout {
    pub folder: String,
    /// What it goes by on this device in place of its branch: the name the user gave it
    /// ([`Kept::names`]), else what its agent works on ([`Kept::topics`]).
    pub name: Option<String>,
    /// `None`: detached, or no git.
    pub branch: Option<String>,
    /// The commit checked out.
    pub head: Option<String>,
    /// Git's main worktree.
    pub main: bool,
    /// Why git keeps it, where someone locked it.
    pub locked: Option<String>,
    /// Its folder is not there any more.
    pub gone: bool,
    /// Its branch is merged.
    pub merged: bool,
    pub saved: Vec<Saved>,
}

/// A saved tab: one entry of the config's `workspaces`.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub id: String,
    pub name: String,
    pub panes: usize,
    /// It holds no layout, only the project: one plain terminal ([`is_bare`]).
    pub bare: bool,
}

/// What git said about a project's folder and the worktrees beside it, in git's order. A bare
/// repository's own row is not among them.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub state: GitState,
    pub rows: Vec<Checkout>,
    /// Why the last look failed; `rows` are then those of the one before.
    pub error: Option<String>,
}

/// Which checkout an open tab belongs to: the project's folder and the checkout's. On this device
/// only. No `PartialEq`: two spellings of a folder are one place ([`Place::same`]).
#[derive(Clone, Debug)]
pub struct Place {
    pub project: String,
    pub folder: String,
    /// The checkout the tab came from, where its agent's session took it along into this one: it
    /// goes back there with that session, or once that is over.
    pub from: Option<String>,
}

impl Place {
    pub fn here(project: &str, folder: &str) -> Place {
        Place { project: project.to_owned(), folder: folder.to_owned(), from: None }
    }

    /// The checkout in `folder` of the project in `project`, both on the server of `profile`.
    /// `None`: one of them can be no folder there.
    pub fn on(profile: &str, project: &str, folder: &str) -> Option<Place> {
        let text = |folder: &str| Some(ServerPlace::new(profile, folder)?.text());
        Some(Place { project: text(project)?, folder: text(folder)?, from: None })
    }

    /// The checkout's folder on the server it is on; `None`: it is on this device.
    pub fn server(&self) -> Option<ServerPlace> {
        ServerPlace::of_text(&self.folder)
    }

    /// Where what starts in `folder` belongs once the worktree is gone: where the tab came from with its
    /// agent, if `folder` is in the worktree it was taken to.
    pub fn back_from(&self, folder: &str) -> Option<&str> {
        self.from.as_deref().filter(|_| is_under(folder, &self.folder))
    }

    pub fn same(&self, other: &Place, windows: bool) -> bool {
        same_path(&self.project, &other.project, windows)
            && same_path(&self.folder, &other.folder, windows)
    }

    /// A place as the session keeps it; `None` for anything else.
    pub fn from_json(v: &Value) -> Option<Place> {
        let field = |key: &str| v.get(key).and_then(Value::as_str);
        let project = field("project").filter(|p| !p.is_empty())?;
        let from = field("from").filter(|from| !from.is_empty()).map(str::to_owned);
        Some(Place { from, ..Place::here(project, field("folder")?) })
    }

    pub fn to_json(&self) -> Value {
        let mut json = json!({"project": self.project, "folder": self.folder});
        if let Some(from) = &self.from {
            json["from"] = from.as_str().into();
        }
        json
    }
}

/// What [`place_of`] goes by for one tab.
pub struct TabFacts<'a> {
    /// The saved entry it shows.
    pub entry: Option<&'a str>,
    pub place: Option<&'a Place>,
    /// The folder its first pane with one ([`folder_of`]) started in.
    pub folder: Option<&'a str>,
}

/// What [`build`] works from.
pub struct Look<'a> {
    pub config: &'a Config,
    /// What git said, by [`listing_key`] of the project's folder.
    pub listings: &'a HashMap<String, Listing>,
    /// The places of the open tabs that show no saved entry.
    pub used: &'a [Place],
    /// The order the user dragged the projects into, and the names of their checkouts.
    pub kept: &'a Kept,
    pub home: &'a str,
    pub windows: bool,
}

/// The key of a project's folder in [`Look::listings`]: one for every spelling of it.
pub fn listing_key(folder: &str, windows: bool) -> String {
    path_key(folder, windows)
}

/// What stands in [`Kept::lists`] for the tabs of no project: no folder has such a name.
pub const OTHER_TABS: &str = ":other";

/// How this device shows the projects, kept in `ui.projects`, which never syncs. A part that does
/// not read is empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    /// Project ids, as the user dragged them.
    pub order: Vec<String>,
    /// The ids of the folded projects, of those with more than one checkout.
    pub folded: Vec<String>,
    /// Which checkouts list their panes against the rule, by the [`listing_key`] of their folder.
    pub lists: Folds<String>,
    /// The names the user gave checkouts, by their folder.
    pub names: Vec<(String, String)>,
    /// What the agents in the worktrees work on, by the worktree's folder.
    pub topics: Vec<(String, Topic)>,
    /// The worktrees with saved tabs, each with the folder of the project that git last listed it
    /// for: until git says so again, its tabs are that project's.
    pub hosts: Vec<(String, String)>,
    /// The pictures the user chose for projects, by their id: a file's name in the data folder, or
    /// [`JUST_A_LETTER`](crate::project_picture::JUST_A_LETTER).
    pub pictures: Vec<(String, String)>,
    /// What a new worktree of a project gets, by the project's id. One without an entry was not asked
    /// yet.
    pub setups: Vec<(String, Setup)>,
    /// The folders "Just start" made.
    pub drafts: Drafts,
    /// The new names of repositories the user wants to hear nothing of: the old one and the new one,
    /// the newest last.
    pub never: Vec<(String, String)>,
    /// Those they put the message about away for, as [`Kept::never`]: the tab Git alone says them.
    pub heard: Vec<(String, String)>,
}

/// How many names are kept in each of [`Kept::never`] and [`Kept::heard`].
const NAMES_KEPT: usize = 50;

/// What a worktree gets its name from while the user gives it none: the work of the first agent
/// that started in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Topic {
    /// What that agent works on, once it is known. Only the agent itself changes it later.
    pub name: Option<String>,
    /// The conversation it is in.
    pub owner: Option<Conversation>,
    /// The branch Trunkr made for the worktree under a name that says nothing ("work-1"), until it
    /// was given the topic's.
    pub branch: Option<String>,
    /// The user chose the branch: that is the worktree's name, and no agent's work.
    pub fixed: bool,
}

/// A worktree's name from the title of its agent's conversation: the words a pane takes of it
/// ([`title_pane_name`]), so that the two read the same. A title in another script has none of
/// those, and is taken as it is; one of signs alone says nothing, and the next one may.
pub fn topic_name(title: &str) -> Option<String> {
    let title = &without_keys(title);
    let plain = title_pane_name(title);
    let letters = |text: &str| text.chars().filter(|c| c.is_alphabetic()).count();
    let foreign = |c: char| c.is_alphabetic() && !matches!(c, '\0'..='\u{24F}');
    if !title.chars().any(foreign) && plain.as_deref().is_some_and(|name| letters(name) > 0) {
        return plain;
    }
    let drawn = |c: char| visible_name(c.encode_utf8(&mut [0; 4])).starts_with(c);
    let shown: String = title.chars().map(|c| if drawn(c) { c } else { ' ' }).collect();
    let name = clamp_agent_pane_name(&shown.split_whitespace().collect::<Vec<_>>().join(" "));
    name.contains(char::is_alphanumeric).then_some(name)
}

/// What a worktree is called until its agent says what it works on.
pub const NEW_WORK: &str = "New work";

impl Topic {
    fn from_json(v: &Value) -> Topic {
        let field = |key: &str| text(v, key).map(str::to_owned);
        Topic {
            name: field("name"),
            owner: field("agent").zip(field("conversation")),
            branch: field("branch"),
            fixed: v["fixed"] == true,
        }
    }

    fn to_json(&self) -> Value {
        let (agent, conversation) = self.owner.clone().unzip();
        let fields = [
            ("name", self.name.clone()),
            ("agent", agent),
            ("conversation", conversation),
            ("branch", self.branch.clone()),
        ];
        let fields = fields.into_iter().filter_map(|(key, v)| Some((key.to_owned(), v?.into())));
        let mut json: Map<String, Value> = fields.collect();
        if self.fixed {
            json.insert("fixed".into(), true.into());
        }
        json.into()
    }
}

/// `names` last in `all`, once, and the oldest away.
fn keep_names(all: &mut Vec<(String, String)>, names: (String, String)) {
    all.retain(|it| *it != names);
    all.push(names);
    all.drain(..all.len().saturating_sub(NAMES_KEPT));
}

/// What of [`Kept`] stands beside `ui.projects`, under [`Kept::MORE`]: a version before 0.74.3 does
/// not know it, and writes `ui.projects` as a whole.
const OF_MORE: [&str; 4] = ["setups", "drafts", "never", "heard"];

impl Kept {
    pub const MORE: &str = "projectsMore";

    /// `kept` as [`Kept::to_json`] gives it, without what goes under [`Kept::MORE`], and that.
    pub fn apart(mut kept: Value) -> (Value, Value) {
        let mut more = Map::new();
        if let Some(kept) = kept.as_object_mut() {
            more.extend(OF_MORE.into_iter().filter_map(|key| kept.remove_entry(key)));
        }
        (kept, more.into())
    }

    pub fn load(config: &Config) -> Kept {
        let ui = config.get("ui");
        let kept = ui.and_then(|ui| ui.get("projects"));
        let more = ui.and_then(|ui| ui.get(Kept::MORE)).or(kept);
        let list = |key: &str| {
            let list = kept.and_then(|kept| kept.get(key)?.as_array()).into_iter().flatten();
            list.filter_map(Value::as_str).map(str::to_owned).collect()
        };
        let names = kept.and_then(|kept| kept.get("names")?.as_object()).into_iter().flatten();
        let name =
            |(folder, name): (&String, &Value)| Some((folder.clone(), name.as_str()?.into()));
        let topics = kept.and_then(|kept| kept.get("topics")?.as_object()).into_iter().flatten();
        let topics = topics.map(|(folder, topic)| (folder.clone(), Topic::from_json(topic)));
        let hosts = kept.and_then(|kept| kept.get("hosts")?.as_object()).into_iter().flatten();
        let pictures = kept.and_then(|kept| kept.get("pictures")?.as_object());
        let pictures = pictures.into_iter().flatten();
        let setups = more.and_then(|more| more.get("setups")?.as_object()).into_iter().flatten();
        let pair = |pair: &Value| Some((pair[0].as_str()?.into(), pair[1].as_str()?.into()));
        let pairs = |key: &str| -> Vec<(String, String)> {
            let all = more.and_then(|more| more.get(key)?.as_array());
            all.into_iter().flatten().filter_map(pair).collect()
        };
        Kept {
            order: list("order"),
            folded: list("folded"),
            // An older version's `foldedCheckouts` is not read: every checkout listed its panes then.
            lists: Folds { open: list("unfolded"), shut: list("foldedHere") },
            names: names.filter_map(name).collect(),
            topics: topics.collect(),
            hosts: hosts.filter_map(name).collect(),
            pictures: pictures.filter_map(name).collect(),
            setups: setups.map(|(id, setup)| (id.clone(), Setup::from_json(setup))).collect(),
            drafts: Drafts::load(more),
            never: pairs("never"),
            heard: pairs("heard"),
        }
    }

    pub fn to_json(&self) -> Value {
        let names: Map<String, Value> = self
            .names
            .iter()
            .map(|(folder, name)| (folder.clone(), name.as_str().into()))
            .collect();
        let mut json = json!({
            "order": self.order,
            "folded": self.folded,
            "unfolded": self.lists.open,
            "foldedHere": self.lists.shut,
            "names": names,
        });
        if !self.topics.is_empty() {
            let topics = self.topics.iter().map(|(folder, t)| (folder.clone(), t.to_json()));
            json["topics"] = topics.collect::<Map<String, Value>>().into();
        }
        if !self.hosts.is_empty() {
            let hosts = self.hosts.iter().map(|(at, host)| (at.clone(), host.as_str().into()));
            json["hosts"] = hosts.collect::<Map<String, Value>>().into();
        }
        if !self.pictures.is_empty() {
            let all = self.pictures.iter().map(|(id, file)| (id.clone(), file.as_str().into()));
            json["pictures"] = all.collect::<Map<String, Value>>().into();
        }
        if !self.setups.is_empty() {
            let all = self.setups.iter().map(|(id, setup)| (id.clone(), setup.to_json()));
            json["setups"] = all.collect::<Map<String, Value>>().into();
        }
        self.drafts.save(&mut json);
        for (key, names) in [("never", &self.never), ("heard", &self.heard)] {
            if !names.is_empty() {
                json[key] = json!(names);
            }
        }
        json
    }

    /// The user wants to hear nothing of the new `names` (old and new) of a repository. Another new
    /// one is told again.
    pub fn never_again(&mut self, names: (String, String)) {
        keep_names(&mut self.never, names);
    }

    /// The user put the message about the new `names` of a repository away: it does not come again.
    pub fn heard_of(&mut self, names: (String, String)) {
        keep_names(&mut self.heard, names);
    }

    /// Writes down which of `projects` the worktrees with saved tabs are part of: those of a project
    /// git has not spoken of yet stay as they are. Whether anything changed.
    pub fn note_hosts(&mut self, projects: &[Project], windows: bool) -> bool {
        let mut hosts = Vec::new();
        for project in projects {
            match project.git {
                _ if project.git == GitState::Unknown || project.may_be_away().is_some() => {
                    let its =
                        |(_, host): &&(String, String)| same_path(host, &project.folder, windows);
                    hosts.extend(self.hosts.iter().filter(its).cloned());
                }
                _ => {
                    let saved = project.checkouts[1..].iter().filter(|c| !c.saved.is_empty());
                    hosts.extend(saved.map(|c| (c.folder.clone(), project.folder.clone())));
                }
            }
        }
        // As the map in the config has them, or every start would find them changed.
        hosts.sort();
        hosts.dedup_by(|a, b| a.0 == b.0);
        let changed = hosts != self.hosts;
        self.hosts = hosts;
        changed
    }

    /// Whether `project` is folded: under any of its ids, as its lead may have gone since.
    pub fn is_folded(&self, project: &Project) -> bool {
        self.folded.iter().any(|id| project.entries.contains(id))
    }

    /// Folds `project`, or unfolds it.
    pub fn fold(&mut self, project: &Project, fold: bool) {
        self.folded.retain(|id| !project.entries.contains(id));
        if fold {
            self.folded.push(project.id.clone());
        }
    }

    /// Whether the checkout in `folder` lists its panes; `here`: the user is in it.
    pub fn lists_panes(&self, folder: &str, here: bool, windows: bool) -> bool {
        self.lists.lists(&listing_key(folder, windows), here)
    }

    /// Folds the checkout in `folder`, or unfolds it.
    pub fn turn_checkout(&mut self, folder: &str, here: bool, windows: bool) {
        self.lists.turn(listing_key(folder, windows), here);
    }

    /// The folders went elsewhere, to where `moved` says: what is kept by them goes along.
    pub fn move_folders(&mut self, moved: impl Fn(&str) -> String, windows: bool) {
        let names = self.names.iter_mut().map(|(folder, _)| folder);
        for folder in names.chain(self.topics.iter_mut().map(|(folder, _)| folder)) {
            *folder = moved(folder);
        }
        for folder in self.lists.open.iter_mut().chain(&mut self.lists.shut) {
            *folder = listing_key(&moved(folder), windows);
        }
        for (folder, host) in &mut self.hosts {
            (*folder, *host) = (moved(folder), moved(host));
        }
        self.hosts.sort();
        self.drafts.move_folders(moved);
    }

    /// The picture the user chose for `project`: under any of its ids, as with [`Self::is_folded`].
    pub fn picture_of(&self, project: &Project) -> Option<&str> {
        let its = |(id, _): &&(String, String)| project.entries.contains(id);
        self.pictures.iter().find(its).map(|(_, file)| &**file)
    }

    /// `project` has the picture `file`; `None`: the one found in its folder again, or its letter.
    pub fn set_picture(&mut self, project: &Project, file: Option<String>) {
        self.pictures.retain(|(id, _)| !project.entries.contains(id));
        self.pictures.extend(file.map(|file| (project.id.clone(), file)));
    }

    /// What a new worktree of `project` gets: under any of its ids, as with [`Self::is_folded`].
    /// `None`: the user was not asked yet.
    pub fn setup_of(&self, project: &Project) -> Option<&Setup> {
        self.setups.iter().find(|(id, _)| project.entries.contains(id)).map(|(_, setup)| setup)
    }

    pub fn set_setup(&mut self, project: &Project, setup: Setup) {
        self.setups.retain(|(id, _)| !project.entries.contains(id));
        self.setups.push((project.id.clone(), setup));
    }

    pub fn name_of(&self, folder: &str, windows: bool) -> Option<&str> {
        self.names.iter().find(|(f, _)| same_path(f, folder, windows)).map(|(_, name)| &**name)
    }

    pub fn topic_of(&self, folder: &str, windows: bool) -> Option<&Topic> {
        self.topics.iter().find(|(f, _)| same_path(f, folder, windows)).map(|(_, topic)| topic)
    }

    /// The topic of the worktree in `folder`, a blank one where there is none yet.
    pub fn topic_mut(&mut self, folder: &str, windows: bool) -> &mut Topic {
        let at = self.topics.iter().position(|(f, _)| same_path(f, folder, windows));
        let at = at.unwrap_or_else(|| {
            self.topics.push((folder.to_owned(), Topic::default()));
            self.topics.len() - 1
        });
        &mut self.topics[at].1
    }

    /// The conversation `of` runs in the worktree in `folder`: the first that does gives the
    /// worktree its name. Another one takes its place only while that has said nothing and is over
    /// (`runs` knows). Whether anything changed.
    pub fn claim(
        &mut self,
        folder: &str,
        of: &Conversation,
        runs: impl Fn(&Conversation) -> bool,
        windows: bool,
    ) -> bool {
        if let Some(topic) = self.topic_of(folder, windows)
            && (topic.fixed
                || topic.name.is_some()
                || topic.owner.as_ref().is_some_and(|owner| owner == of || runs(owner)))
        {
            return false;
        }
        self.topic_mut(folder, windows).owner = Some(of.clone());
        true
    }

    /// The conversation `of` says what it works on: every worktree it names takes that, once. `own`:
    /// the agent chose the name itself, which holds at any time. Whether anything changed.
    pub fn name_by(&mut self, of: &Conversation, name: &str, own: bool) -> bool {
        let mut changed = false;
        for (_, topic) in &mut self.topics {
            let takes = topic.owner.as_ref() == Some(of) && (own || topic.name.is_none());
            if takes && !topic.fixed && topic.name.as_deref() != Some(name) {
                topic.name = Some(name.to_owned());
                changed = true;
            }
        }
        changed
    }

    /// The checkout in `folder` goes by `name`; blank brings the automatic one back.
    pub fn set_name(&mut self, folder: &str, name: &str, windows: bool) {
        self.names.retain(|(f, _)| !same_path(f, folder, windows));
        if !name.trim().is_empty() {
            self.names.push((folder.to_owned(), name.trim().to_owned()));
        }
    }

    /// Project `id` put where project `onto` stands: before it when it comes from below, after it
    /// from above, as a dragged row lands. The order it is taken from is the one of `projects`,
    /// which the first drag pins.
    pub fn move_project(&mut self, projects: &[Project], id: &str, onto: &str) {
        let mut order: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
        let at = |id: &str| projects.iter().position(|p| p.id == id);
        let (Some(from), Some(to)) = (at(id), at(onto)) else { return };
        let moved = order.remove(from);
        order.insert(to, moved);
        self.order = order;
    }

    /// The worktree in `folder` was removed: what it was called goes, and its fold.
    pub fn forget(&mut self, folder: &str, windows: bool) {
        self.lists.set(listing_key(folder, windows), false, false);
        self.names.retain(|(f, _)| !same_path(f, folder, windows));
        self.topics.retain(|(f, _)| !same_path(f, folder, windows));
    }

    /// What `was` had of a project that was removed since and is there again: its saved `entries`,
    /// and its checkouts in `folders`.
    pub fn take_back(&mut self, was: &Kept, entries: &[String], folders: &[&str], windows: bool) {
        for (at, id) in was.order.iter().enumerate().filter(|(_, id)| entries.contains(id)) {
            if !self.order.contains(id) {
                self.order.insert(at.min(self.order.len()), id.clone());
            }
        }
        for id in was.folded.iter().filter(|id| entries.contains(id)) {
            if !self.folded.contains(id) {
                self.folded.push(id.clone());
            }
        }
        for (id, file) in was.pictures.iter().filter(|(id, _)| entries.contains(id)) {
            if !self.pictures.iter().any(|(other, _)| other == id) {
                self.pictures.push((id.clone(), file.clone()));
            }
        }
        for (id, setup) in was.setups.iter().filter(|(id, _)| entries.contains(id)) {
            if !self.setups.iter().any(|(other, _)| other == id) {
                self.setups.push((id.clone(), setup.clone()));
            }
        }
        let new = |folder: &str, there: Vec<&String>| {
            folders.iter().any(|own| same_path(own, folder, windows))
                && !there.iter().any(|other| same_path(other, folder, windows))
        };
        for (to, was) in
            [(&mut self.lists.open, &was.lists.open), (&mut self.lists.shut, &was.lists.shut)]
        {
            for folder in was {
                if new(folder, to.iter().collect()) {
                    to.push(folder.clone());
                }
            }
        }
        for (to, was) in [(&mut self.names, &was.names), (&mut self.hosts, &was.hosts)] {
            for (folder, said) in was {
                if new(folder, to.iter().map(|(there, _)| there).collect()) {
                    to.push((folder.clone(), said.clone()));
                }
            }
        }
        for (folder, topic) in &was.topics {
            if new(folder, self.topics.iter().map(|(there, _)| there).collect()) {
                self.topics.push((folder.clone(), topic.clone()));
            }
        }
    }

    /// Without what no longer exists: projects that are gone and, once git has said what there is
    /// for every one of `projects`, the folders none of them has. Before that a folder may just not
    /// be listed yet, and those on a server stay while a project there may be away.
    pub fn prune(&mut self, projects: &[Project], answered: bool, home: &str, windows: bool) {
        let there = |id: &String| projects.iter().any(|p| p.entries.contains(id));
        self.order.retain(there);
        self.folded.retain(there);
        self.pictures.retain(|(id, _)| there(id));
        self.setups.retain(|(id, _)| there(id));
        self.drafts.prune(projects, home, windows);
        if answered {
            let away: Vec<ServerPlace> = projects.iter().filter_map(Project::may_be_away).collect();
            let there = |folder: &str| {
                let mut all = projects.iter().flat_map(|p| &p.checkouts);
                let on = ServerPlace::of_text(folder);
                all.any(|c| same_path(&c.folder, folder, windows))
                    || on.is_some_and(|on| away.iter().any(|p| p.profile == on.profile))
            };
            let listed = |folder: &String| folder == OTHER_TABS || there(folder);
            self.lists.open.retain(listed);
            self.lists.shut.retain(listed);
            self.names.retain(|(folder, _)| there(folder));
            self.topics.retain(|(folder, _)| there(folder));
        }
    }
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether entries on `folder` are one project. The home folder and an empty one hold unrelated
/// entries (most SSH workspaces sit there): each stays a project of its own.
fn groups(folder: &str, home: &str, windows: bool) -> bool {
    !folder.is_empty() && (home.is_empty() || !same_path(folder, home, windows))
}

/// Whether what lies in `checkout` is of its project. Not where the home folder is that or in it:
/// nearly every folder would be the project's.
pub fn takes_what_is_in(checkout: &str, home: &str, windows: bool) -> bool {
    !checkout.is_empty() && !inside(home, checkout, windows)
}

/// Whether a pane of `leaf` runs in a folder of this computer: no server's, page's or block's.
pub fn is_local(leaf: &Node) -> bool {
    !leaf.get("ssh").is_some_and(js_truthy) && !needs_no_shell(leaf)
}

/// Whether a pane of `leaf` runs in a folder a project can have: one of this computer, or one of a
/// server that it was opened in.
pub fn has_folder(leaf: &Node) -> bool {
    is_local(leaf) || PaneLaunch::of_leaf(leaf).server_place().is_some()
}

/// The folder a pane of `leaf` starts in, as projects have it; `None`: none, or it does not say.
pub fn folder_of(leaf: &Node) -> Option<String> {
    match PaneLaunch::of_leaf(leaf).server_place() {
        Some(there) => Some(there.text()),
        None => text(leaf, "cwd").filter(|_| is_local(leaf)).map(str::to_owned),
    }
}

/// The folder of saved entry `w`, as [`Project::folder`] has it.
pub fn entry_folder(config: &Config, w: &Value) -> String {
    let root = text(w, "rootCwd").unwrap_or_default();
    let here = || effective_path(config, root, &ws_link_key(text(w, "id").unwrap_or_default()));
    entry_server(w).map_or_else(|| here().to_owned(), |there| there.text())
}

/// The folder on a server that saved entry `w` is on.
pub fn entry_server(w: &Value) -> Option<ServerPlace> {
    w.get("server").and_then(ServerPlace::from_json)
}

/// Whether saved entry `w` holds no layout: one plain terminal, without a command and without a
/// name the user gave it or the tab. A click on its project opens nothing by itself.
fn is_bare(w: &Value) -> bool {
    let named = |leaf: &Node| {
        let Some(name) = text(leaf, "name") else { return false };
        let note = leaf.get("nameBy").filter(|note| text(note, "name") == Some(name));
        match note.and_then(|note| text(note, "by")) {
            Some(by) => by == "user",
            None => !is_first_name(name),
        }
    };
    let plain = |leaf: &Node| {
        has_folder(leaf) && PaneLaunch::of_leaf(leaf).start_command.is_none() && !named(leaf)
    };
    saved_panes(w) == 1
        && w.get(PROJECT_NAME).is_none()
        && text(w, "startCommand").is_none_or(|c| c.trim().is_empty())
        && w.get("tree")
            .and_then(normalize_tree)
            .is_none_or(|tree| all_leaves(&tree).into_iter().all(plain))
}

/// `text` for sorting, its numbers by their value: "step-2" is before "step-10".
fn numbers_by_value(text: &str) -> Vec<(usize, String)> {
    let mut parts: Vec<(bool, String)> = Vec::new();
    for c in text.chars() {
        let digit = c.is_ascii_digit();
        match parts.last_mut().filter(|part| part.0 == digit) {
            Some((_, part)) => part.push(c),
            None => parts.push((digit, c.into())),
        }
    }
    // The longer number is the larger one.
    let key = |(digit, part): (bool, String)| match part.trim_start_matches('0') {
        number if digit => (number.len(), number.to_owned()),
        _ => (0, part),
    };
    parts.into_iter().map(key).collect()
}

/// The projects of the config, in the order the sidebar has them: as the user dragged them, then
/// the pinned ones, then as the list has them. Every entry is in exactly one.
pub fn build(look: &Look) -> Vec<Project> {
    let same = |a: &str, b: &str| same_path(a, b, look.windows);
    let groups = |folder: &str| groups(folder, look.home, look.windows);
    let list = look.config.get("workspaces").and_then(Value::as_array);
    let mut found: Vec<Project> = Vec::new();
    let mut pinned: HashSet<String> = HashSet::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for w in list.into_iter().flatten() {
        // Two entries with one id: only the first can be opened.
        let Some(id) = text(w, "id").filter(|id| seen.insert(id)) else { continue };
        let folder = &*entry_folder(look.config, w);
        let name = text(w, "name").unwrap_or_default().to_owned();
        let saved = Saved { id: id.into(), name, panes: saved_panes(w), bare: is_bare(w) };
        let known = found.iter_mut().find(|p| groups(folder) && same(&p.folder, folder));
        if let Some(project) = known {
            // Hiding marks every entry, so one that is not marked shows the project.
            project.hidden &= is_hidden(w);
            project.entries.push(id.into());
            project.checkouts[0].saved.push(saved);
            continue;
        }
        if is_pinned(w) {
            pinned.insert(id.into());
        }
        let own = Checkout { folder: folder.into(), saved: vec![saved], ..Checkout::default() };
        found.push(Project {
            id: id.into(),
            name: project_name(w).to_owned(),
            folder: folder.into(),
            hidden: is_hidden(w),
            git: GitState::Unknown,
            checkouts: vec![own],
            entries: vec![id.into()],
        });
    }

    let listing = |p: &Project| look.listings.get(&listing_key(&p.folder, look.windows));
    let repo = |p: &Project| listing(p).filter(|l| l.state == GitState::Repo);
    // A project on a linked worktree is a checkout of the one on the repository's main folder: as
    // git lists it, or did the last time until it answers again.
    let was = |p: &Project| {
        let (_, host) = look.kept.hosts.iter().find(|(at, _)| same(at, &p.folder))?;
        let unasked = |h: &Project| listing(h).is_none_or(|l| l.state == GitState::Unknown);
        found.iter().position(|h| same(&h.folder, host) && unasked(h))
    };
    let host = |p: &Project| {
        let listed = found.iter().position(|h| {
            let rows = repo(h).map(|l| l.rows.as_slice()).unwrap_or_default();
            rows.iter().any(|r| r.main && same(&r.folder, &h.folder))
                && rows.iter().any(|r| !r.main && same(&r.folder, &p.folder))
        });
        listed.or_else(|| was(p))
    };
    let hosts: Vec<Option<usize>> =
        found.iter().map(|p| host(p).filter(|_| groups(&p.folder))).collect();
    let mut guests: HashMap<usize, Vec<Project>> = HashMap::new();
    let mut projects: Vec<(usize, Project)> = Vec::new();
    for (i, project) in found.iter().enumerate() {
        // Two listings that contradict each other move nothing: no entry may get lost.
        match hosts[i].filter(|&host| hosts[host].is_none()) {
            Some(host) => guests.entry(host).or_default().push(project.clone()),
            None => projects.push((i, project.clone())),
        }
    }
    for (i, project) in &mut projects {
        let mut moved_in = guests.remove(i).unwrap_or_default();
        let said = listing(project);
        project.git = said.map_or(GitState::Unknown, |said| said.state);
        // The project's own row, whatever its folder is to git; the others only of a repository.
        for row in said.into_iter().flat_map(|said| &said.rows) {
            if same(&row.folder, &project.folder) {
                let own = &mut project.checkouts[0];
                let (folder, saved) =
                    (std::mem::take(&mut own.folder), std::mem::take(&mut own.saved));
                *own = Checkout { folder, saved, ..row.clone() };
            } else if project.git == GitState::Repo {
                let mut saved = Vec::new();
                for guest in moved_in.iter_mut().filter(|g| same(&g.folder, &row.folder)) {
                    project.entries.append(&mut guest.entries);
                    saved.append(&mut guest.checkouts[0].saved);
                }
                project.checkouts.push(Checkout { saved, ..row.clone() });
            }
        }
        // Those git has yet to list again.
        for guest in moved_in.iter_mut().filter(|g| !g.entries.is_empty()) {
            project.entries.append(&mut guest.entries);
            project.checkouts.append(&mut guest.checkouts);
        }
    }

    let mut projects: Vec<Project> = projects.into_iter().map(|(_, p)| p).collect();
    // A worktree with a tab open keeps its row: not listed yet, or gone from the disk.
    for place in look.used {
        let Some(at) = project_at(&projects, &place.project, look.windows) else { continue };
        let project = &mut projects[at];
        if project.checkouts.iter().any(|c| same(&c.folder, &place.folder)) {
            continue;
        }
        let answered = look
            .listings
            .get(&listing_key(&project.folder, look.windows))
            .is_some_and(|l| l.state == GitState::Repo && l.error.is_none());
        let folder = place.folder.clone();
        project.checkouts.push(Checkout { folder, gone: answered, ..Checkout::default() });
    }

    for project in &mut projects {
        let key = |c: &Checkout| numbers_by_value(&path_key(&c.folder, look.windows));
        project.checkouts[1..].sort_by_cached_key(key);
    }

    let used = |folder: &str| look.used.iter().any(|place| same(&place.folder, folder));
    for (at, checkout) in projects.iter_mut().flat_map(|p| p.checkouts.iter_mut().enumerate()) {
        checkout.name = look.kept.name_of(&checkout.folder, look.windows).map(str::to_owned);
        // Never the project's own folder.
        let topic = look.kept.topic_of(&checkout.folder, look.windows).filter(|_| at > 0);
        let Some(topic) = topic.filter(|_| checkout.name.is_none()) else { continue };
        checkout.name = topic.name.clone().filter(|_| !topic.fixed);
        // What starts in it says so soon; with nothing in it any more its branch is all there is.
        let made = topic.branch.is_some() && topic.branch == checkout.branch;
        if checkout.name.is_none() && made && used(&checkout.folder) {
            checkout.name = Some(NEW_WORK.to_owned());
        }
    }

    let order = &look.kept.order;
    let dragged = |p: &Project| p.entries.iter().find_map(|id| order.iter().position(|o| o == id));
    projects.sort_by_cached_key(|p| {
        let at = dragged(p);
        (at.unwrap_or(usize::MAX), at.is_none() && !pinned.contains(&p.id))
    });
    projects
}

/// The project a [`Place`] names: by its folder, or by its id where several share one.
fn project_at(projects: &[Project], project: &str, windows: bool) -> Option<usize> {
    projects.iter().position(|p| p.id == project).or_else(|| {
        projects.iter().position(|p| !p.folder.is_empty() && same_path(&p.folder, project, windows))
    })
}

/// The place of checkout `at` ([`place_of`]'s answer). A project that shares its folder with
/// another one (the home folder's) goes by its id, or its tabs would all be the first one's.
pub fn place_at(projects: &[Project], at: (usize, usize), windows: bool) -> Option<Place> {
    let project = projects.get(at.0)?;
    let checkout = project.checkouts.get(at.1)?;
    let alone = !project.folder.is_empty()
        && projects.iter().filter(|p| same_path(&p.folder, &project.folder, windows)).count() == 1;
    Some(Place::here(if alone { &project.folder } else { &project.id }, &checkout.folder))
}

/// Which project and which of its checkouts a tab belongs to; `None`: a loose tab. By the entry it
/// shows, by its place, by its place's folder where that is another project's now, and without a
/// place by the folder it runs in: the deepest checkout around it, never one the home folder is in
/// ([`takes_what_is_in`]).
pub fn place_of(
    tab: &TabFacts,
    projects: &[Project],
    home: &str,
    windows: bool,
) -> Option<(usize, usize)> {
    let checkouts = || {
        projects.iter().enumerate().flat_map(|(p, project)| {
            project.checkouts.iter().enumerate().map(move |(c, at)| ((p, c), at))
        })
    };
    if let Some(entry) = tab.entry
        && let Some((at, _)) = checkouts().find(|(_, c)| c.saved.iter().any(|s| s.id == entry))
    {
        return Some(at);
    }
    if let Some(place) = tab.place {
        let here = |c: &Checkout| same_path(&c.folder, &place.folder, windows);
        if let Some(p) = project_at(projects, &place.project, windows)
            && let Some(c) = projects[p].checkouts.iter().position(here)
        {
            return Some((p, c));
        }
        // A project's own folder before another one's worktree there.
        let there = checkouts().filter(|(_, c)| groups(&c.folder, home, windows) && here(c));
        return there.min_by_key(|((_, c), _)| *c != 0).map(|(at, _)| at);
    }
    let folder = tab.folder?;
    let takes = |c: &Checkout| {
        takes_what_is_in(&c.folder, home, windows) && inside(folder, &c.folder, windows)
    };
    let around = checkouts().filter(|(_, c)| takes(c));
    // The first of the deepest ones.
    around
        .min_by_key(|((_, c), at)| {
            (std::cmp::Reverse(path_key(&at.folder, windows).len()), *c != 0)
        })
        .map(|(at, _)| at)
}

/// Checkout `at` in words: "shop · fix/header", the project alone where its branch is not known.
/// Whole: who shows it cuts it.
pub fn label(projects: &[Project], at: (usize, usize)) -> String {
    let Some(project) = projects.get(at.0) else { return String::new() };
    let name = visible_name(&project.name);
    match project.checkouts.get(at.1).and_then(|c| checkout_name(c, at.1 == 0)) {
        Some(checkout) => format!("{name} \u{b7} {}", visible_name(&checkout)),
        None => name,
    }
}

/// What a checkout goes by: its name ([`Checkout::name`]), its branch, its short commit, else a
/// worktree's folder. `None` for a project's `own` folder of which none is known.
pub fn checkout_name(checkout: &Checkout, own: bool) -> Option<String> {
    let folder = || {
        let path = checkout.folder.trim_end_matches(['/', '\\']);
        path.rsplit(['/', '\\']).next().filter(|n| !own && !n.is_empty()).map(str::to_owned)
    };
    checkout.name.clone().or_else(|| branch_name(checkout)).or_else(folder)
}

/// A checkout's branch, or the short commit it is detached at.
pub fn branch_name(checkout: &Checkout) -> Option<String> {
    let commit = || Some(checkout.head.as_ref()?.chars().take(7).collect());
    checkout.branch.clone().or_else(commit)
}

/// What keeps a row from showing its branch: something is up with its folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The project's folder is not on this device.
    Missing,
    /// It is, under another name or elsewhere than it was.
    Moved,
    /// This device has no SSH profile for the project's server.
    NoServer,
    /// The project's folder is not on its server.
    NotThere,
    Untrusted,
    Unsafe,
    /// A worktree whose folder is not there any more.
    Gone,
}

/// Why the user is asked to trust a folder, and what "Not now" means.
pub const TRUST_WHY: &str =
    "Git runs programs that a folder brings along, so it stays off until you trust it";

/// The question whether the user vouches for `folders`, as they are called: its title and its text.
pub fn trust_question(folders: &[String]) -> (&'static str, String) {
    let (title, ask) = match folders {
        [_] => ("Trust this folder?", "Is it yours"),
        _ => ("Trust these folders?", "Are they yours"),
    };
    let names = folders.join(", ");
    (title, format!("{ask}, or from somebody you trust? {TRUST_WHY}.\n{names}"))
}

/// Why nothing of a project shows whose server's profile is not here.
pub const NO_SERVER: &str = concat!("Its server is not set up on ", crate::here!());

impl Trouble {
    /// Of checkout `at` of `project`; `missing`: this device does not have the project's folder, or
    /// does not know its server.
    pub fn of(project: &Project, at: usize, missing: bool) -> Option<Trouble> {
        let there = project.server().is_some();
        if there && missing {
            return Some(Trouble::NoServer);
        }
        if at > 0 {
            return project.checkouts.get(at).filter(|c| c.gone).map(|_| Trouble::Gone);
        }
        match project.git {
            _ if missing => Some(Trouble::Missing),
            _ if there && project.checkouts[0].gone => Some(Trouble::NotThere),
            GitState::Untrusted => Some(Trouble::Untrusted),
            GitState::Unsafe => Some(Trouble::Unsafe),
            GitState::Unknown | GitState::Folder | GitState::Repo => None,
        }
    }

    /// Whether there is no folder to work in, as far as this device can tell.
    pub fn has_no_folder(self) -> bool {
        match self {
            Trouble::Missing
            | Trouble::Moved
            | Trouble::NoServer
            | Trouble::NotThere
            | Trouble::Gone => true,
            Trouble::Untrusted | Trouble::Unsafe => false,
        }
    }

    /// Whether [`Self::text`] is something to do, and can be clicked.
    pub fn can_be_clicked(self) -> bool {
        match self {
            Trouble::Missing | Trouble::Moved | Trouble::NoServer | Trouble::Untrusted => true,
            Trouble::NotThere | Trouble::Unsafe | Trouble::Gone => false,
        }
    }

    /// Said where the branch stands otherwise.
    pub fn text(self) -> &'static str {
        match self {
            Trouble::Missing => "Find folder\u{2026}",
            Trouble::Moved => "Follow",
            Trouble::NoServer => "Pick a server\u{2026}",
            Trouble::NotThere => "Folder not found",
            Trouble::Untrusted => "Trust\u{2026}",
            Trouble::Unsafe => "No git here",
            Trouble::Gone => "Folder is gone",
        }
    }

    /// Why, for the tooltip; `folder` is where one that moved is now. `tabs`: the row still has open ones.
    pub fn tip(self, folder: &str, tabs: bool) -> String {
        match self {
            Trouble::Missing => format!("{folder} is not on {}", crate::here!()),
            Trouble::Moved => format!("Now in {folder}"),
            Trouble::NoServer => NO_SERVER.into(),
            Trouble::NotThere => format!("{folder} is not on the server"),
            Trouble::Untrusted => TRUST_WHY.into(),
            Trouble::Unsafe => "This repository's git files point outside it".into(),
            Trouble::Gone if tabs => "Close its tabs to remove this row".into(),
            Trouble::Gone => "git still lists it".into(),
        }
    }
}

/// How many checkouts with nothing open a project lists before the row that says how many more.
const IDLE_SHOWN: usize = 5;

/// The checkouts of `project` the sidebar lists, in their order, and how many it leaves out. Always
/// the project's own folder, the `chosen` one and those `in_use` (with a tab open), of the others the
/// first few: agents leave dozens of them behind. Choosing one of these brings in no other, so no
/// row moves under the click. All of them with `all`, or when the row that counts them would stand
/// for one.
pub fn shown_checkouts(
    project: &Project,
    chosen: Option<usize>,
    in_use: impl Fn(usize) -> bool,
    all: bool,
) -> (Vec<usize>, usize) {
    let every = 0..project.checkouts.len();
    let idle = every.clone().filter(|&i| i > 0 && !in_use(i));
    let hidden: Vec<usize> = idle.skip(IDLE_SHOWN).filter(|&i| Some(i) != chosen).collect();
    if all || hidden.len() <= 1 {
        return (every.collect(), 0);
    }
    (every.filter(|i| !hidden.contains(i)).collect(), hidden.len())
}

/// `project` on `path` on this device: the re-link of every entry on its own folder, and of every
/// other one that was synced with the same folder and is `missing` here (its keys as
/// [`ws_link_key`] has them). Moved alone, one entry would leave its project.
pub fn relink(
    config: &Config,
    project: &Project,
    missing: &HashSet<String>,
    path: &str,
    windows: bool,
) -> Config {
    let list = config.get("workspaces").and_then(Value::as_array).into_iter().flatten();
    let root = |w: &Value| text(w, "rootCwd").unwrap_or_default().to_owned();
    let entries: Vec<(&str, String)> =
        list.filter_map(|w| Some((text(w, "id")?, root(w)))).collect();
    let own = |id: &str| project.checkouts[0].saved.iter().any(|saved| saved.id == id);
    let synced = |root: &str| entries.iter().any(|(id, r)| own(id) && same_path(r, root, windows));
    let moves = |id: &str, root: &str| {
        own(id) || (!root.is_empty() && missing.contains(&ws_link_key(id)) && synced(root))
    };
    let moved = entries.iter().filter(|(id, root)| moves(id, root));
    moved.fold(config.clone(), |config, (id, root)| {
        // Back on the synced folder there is nothing to keep.
        let link = Some(path).filter(|path| !same_path(path, root, windows));
        set_path_link(&config, &ws_link_key(id), link)
    })
}

/// What the folder or the repository `now` of a project is called once that, `was` until then, is called
/// `name`: written the way it is. "foyer-web" of "Foyer web" is "foyer-shop" for "Foyer shop"; one that has
/// a name of its own gets `name` as it is.
pub fn written_alike(now: &str, was: &str, name: &str) -> String {
    let plain = |text: &str| {
        let text = text.to_lowercase();
        text.split_whitespace().collect::<Vec<_>>().join("-")
    };
    if now != was && now == plain(was) { plain(name) } else { name.to_owned() }
}

/// `name`, or with a number after it where one of `taken` has that name already, in any case.
pub fn free_name(name: &str, taken: &[&str]) -> String {
    let free = |name: &str| !taken.iter().any(|t| t.trim().to_lowercase() == name.to_lowercase());
    let numbered = (2..).map(|n| format!("{name} {n}"));
    std::iter::once(name.to_owned()).chain(numbered).find(|name| free(name)).unwrap_or_default()
}

/// What the panes of a tab take from the level above their own picks. `own` is the saved entry the
/// tab shows, `ids` all entries of its project, the lead first; both empty for a loose tab. The
/// shell and the start command are the entry's own; a tab without one takes the lead's shell and
/// no command. What of the Library it gets is the project's, so it carries all of `ids`.
pub fn launch_of(config: &Config, own: Option<&str>, ids: &[String]) -> PaneLaunch {
    let entry = own.or(ids.first().map(String::as_str));
    let mut launch = entry.map(|id| workspaces::launch_of(config, id)).unwrap_or_default();
    if own.is_none() {
        launch.start_command = None;
    }
    launch.project = ids.to_vec();
    launch
}

/// The entry whose About the agents of a tab hear and keep: the one the tab shows if it has an
/// About, else the project's lead. One `held` back (another account's sync brought it in) is
/// passed over.
pub fn about_entry<'a>(
    config: &Config,
    own: Option<&'a str>,
    ids: &'a [String],
    held: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let free = |id: &&str| !held(id);
    own.filter(|id| workspace_about::text(config, id).is_some())
        .filter(free)
        .or(ids.first().map(String::as_str).filter(free))
        .or(own.filter(free))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) const HOME: &str = "/home/u";

    pub(super) fn config(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn entry(id: &str, folder: &str) -> Value {
        json!({"id": id, "name": id, "rootCwd": folder, "grid": {"rows": 1, "cols": 1}})
    }

    fn workspaces(entries: Vec<Value>) -> Config {
        config(json!({"workspaces": entries}))
    }

    fn row(folder: &str, branch: &str, main: bool) -> Checkout {
        let branch = Some(branch.to_owned());
        Checkout { folder: folder.into(), branch, main, ..Checkout::default() }
    }

    fn repo(rows: Vec<Checkout>) -> Listing {
        Listing { state: GitState::Repo, rows, error: None }
    }

    /// `/code/shop` with one worktree beside it, as git lists them.
    fn shop() -> Listing {
        repo(vec![row("/code/shop", "main", true), row("/code/shop.worktrees/fix", "fix", false)])
    }

    fn listed(all: Vec<(&str, Listing)>) -> HashMap<String, Listing> {
        all.into_iter().map(|(folder, l)| (listing_key(folder, false), l)).collect()
    }

    fn built_with(
        config: &Config,
        listings: &HashMap<String, Listing>,
        used: &[Place],
        order: &[String],
    ) -> Vec<Project> {
        let kept = Kept { order: order.to_vec(), ..Kept::default() };
        build(&Look { config, listings, used, kept: &kept, home: HOME, windows: false })
    }

    fn built(config: &Config, listings: &HashMap<String, Listing>) -> Vec<Project> {
        built_with(config, listings, &[], &[])
    }

    fn ids(projects: &[Project]) -> Vec<Vec<&str>> {
        projects.iter().map(|p| p.entries.iter().map(String::as_str).collect()).collect()
    }

    fn folders(p: &Project) -> Vec<&str> {
        p.checkouts.iter().map(|c| c.folder.as_str()).collect()
    }

    fn at(
        projects: &[Project],
        entry: Option<&str>,
        place: Option<&Place>,
        folder: &str,
    ) -> Option<(usize, usize)> {
        let folder = Some(folder).filter(|f| !f.is_empty());
        place_of(&TabFacts { entry, place, folder }, projects, HOME, false)
    }

    #[test]
    fn a_topic_reads_as_the_panes_name_does() {
        for (title, want) in [
            ("Fix login redirect", Some("Fix login redirect")),
            ("Fix the\u{202e} login\u{1b}[31m", title_pane_name("Fix the login[31m").as_deref()),
            (
                "\u{30ed}\u{30b0}\u{30a4}\u{30f3}\u{3092}\u{76f4}\u{3059}",
                Some("\u{30ed}\u{30b0}\u{30a4}\u{30f3}\u{3092}\u{76f4}\u{3059}"),
            ),
            ("  \u{200b} ", None),
            ("\u{1f680}\u{1f525} -> ...", None),
        ] {
            assert_eq!(topic_name(title).as_deref(), want, "{title:?}");
        }
        let long = topic_name("Rework how the settings of a project are saved and read").unwrap();
        assert_eq!(long, "Rework how the settings of a project are saved");
    }

    #[test]
    fn entries_on_one_folder_are_one_project_and_home_never_groups() {
        let mut c = workspaces(vec![
            entry("shop", "/code/shop"),
            entry("server", HOME),
            entry("agents", "/elsewhere"),
            entry("router", "/home/u/"),
            entry("none", ""),
            entry("nothing", ""),
        ]);
        // Linked to the shop's folder on this device.
        c.insert("pathLinks".into(), json!({"links": {"workspace:agents": "/code/shop/"}}));
        let all = built(&c, &HashMap::new());
        let want =
            [vec!["shop", "agents"], vec!["server"], vec!["router"], vec!["none"], vec!["nothing"]];
        assert_eq!(ids(&all), want);
        let first = &all[0];
        assert_eq!(
            (first.id.as_str(), first.name.as_str(), first.git),
            ("shop", "shop", GitState::Unknown)
        );
        assert_eq!(folders(first), ["/code/shop"]);
        let saved: Vec<&str> = first.checkouts[0].saved.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(saved, ["shop", "agents"]);
    }

    /// A project found again takes the entries of its folder along that are missing too, and none
    /// that is somewhere of its own; put back where it was synced, no link stays behind.
    #[test]
    fn a_project_on_another_folder_stays_one_project() {
        let mut c = workspaces(vec![
            entry("shop", "/code/shop"),
            entry("agents", "/code/shop"),
            entry("mine", "/code/shop"),
            entry("docs", "/code/docs"),
        ]);
        let links = json!({"links": {"workspace:mine": "/own", "workspace:agents": "/lost"}});
        c.insert("pathLinks".into(), links);
        let missing = ["shop", "agents", "docs"].map(ws_link_key).into_iter().collect();
        let all = built(&c, &HashMap::new());
        let moved = relink(&c, &all[0], &missing, "/new/shop", false);
        let all = built(&moved, &HashMap::new());
        assert_eq!(ids(&all), [vec!["shop", "agents"], vec!["mine"], vec!["docs"]]);
        assert_eq!(all[0].folder, "/new/shop");
        let back = relink(&moved, &all[0], &HashSet::new(), "/code/shop", false);
        assert_eq!(back["pathLinks"]["links"], json!({"workspace:mine": "/own"}));
    }

    #[test]
    fn worktrees_stand_by_the_value_of_the_numbers_in_their_names() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        let names = ["zoo", "step-1", "step-10", "step-2", "main-2"];
        let rows = names.map(|name| row(&format!("/code/shop.worktrees/{name}"), name, false));
        let rows = [row("/code/shop", "main", true)].into_iter().chain(rows).collect();
        let all = built(&c, &listed(vec![("/code/shop", repo(rows))]));
        let names = all[0].checkouts.iter().filter_map(|c| c.branch.as_deref());
        let want = ["main", "main-2", "step-1", "step-2", "step-10", "zoo"];
        assert_eq!(names.collect::<Vec<_>>(), want);
    }

    #[test]
    fn a_folder_is_written_as_it_was() {
        assert_eq!(written_alike("foyer-web", "Foyer web", "Foyer  Shop"), "foyer-shop");
        assert_eq!(written_alike("shop", "shop", "My Shop"), "My Shop");
        assert_eq!(written_alike("web-2", "Foyer web", "Foyer shop"), "Foyer shop");
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        assert_eq!(free_name("shop", &["docs"]), "shop");
        assert_eq!(free_name("shop", &["Shop ", "shop 2"]), "shop 3");
    }

    #[test]
    fn a_project_is_hidden_while_all_its_entries_are() {
        let hidden = |id: &str| {
            let mut w = entry(id, "/code/shop");
            w["hidden"] = json!(true);
            w
        };
        let both = built(&workspaces(vec![hidden("a"), hidden("b")]), &HashMap::new());
        assert!(both[0].hidden);
        let one = built(&workspaces(vec![hidden("a"), entry("b", "/code/shop")]), &HashMap::new());
        assert!(!one[0].hidden, "an entry nobody hid went out of sight");
    }

    /// Alone until git answered, then a saved tab of the main checkout's project.
    #[test]
    fn an_entry_on_a_linked_worktree_joins_the_main_checkouts_project() {
        let c =
            workspaces(vec![entry("fix", "/code/shop.worktrees/fix"), entry("shop", "/code/shop")]);
        assert_eq!(ids(&built(&c, &HashMap::new())), [["fix"], ["shop"]]);
        let all = built(&c, &listed(vec![("/code/shop", shop())]));
        assert_eq!(ids(&all), [["shop", "fix"]]);
        assert_eq!(folders(&all[0]), ["/code/shop", "/code/shop.worktrees/fix"]);
        assert_eq!(all[0].checkouts[1].saved[0].id, "fix");
        assert_eq!(all[0].checkouts[0].branch.as_deref(), Some("main"));
        // Without a project on the main checkout it stays what it is, its own folder first.
        let alone = workspaces(vec![entry("fix", "/code/shop.worktrees/fix")]);
        let all = built(&alone, &listed(vec![("/code/shop.worktrees/fix", shop())]));
        assert_eq!(ids(&all), [["fix"]]);
        assert_eq!(folders(&all[0]), ["/code/shop.worktrees/fix", "/code/shop"]);
    }

    /// WHEN the app starts again, or git does not answer, THEN a saved tab on a worktree is still its
    /// project's, with that project's settings, until git says otherwise.
    #[test]
    fn a_worktrees_saved_tab_stays_its_projects_until_git_answers() {
        let c =
            workspaces(vec![entry("fix", "/code/shop.worktrees/fix"), entry("shop", "/code/shop")]);
        let with = |kept: &Kept, listings: &HashMap<String, Listing>| {
            build(&Look { config: &c, listings, used: &[], kept, home: HOME, windows: false })
        };
        let mut kept = Kept::default();
        let answered = listed(vec![("/code/shop", shop())]);
        assert!(kept.note_hosts(&with(&kept, &answered), false));
        let next = Kept::load(&config(json!({"ui": {"projects": kept.to_json()}})));
        let silent = listed(vec![("/code/shop", Listing { state: GitState::Unknown, ..shop() })]);
        for listings in [HashMap::new(), silent] {
            let all = with(&next, &listings);
            assert_eq!(ids(&all), [["shop", "fix"]]);
            assert_eq!(folders(&all[0]), ["/code/shop", "/code/shop.worktrees/fix"]);
            assert_eq!(all[0].checkouts[1].saved[0].id, "fix");
            assert!(!next.clone().note_hosts(&all, false), "git said nothing new");
        }
        let gone = listed(vec![("/code/shop", repo(vec![row("/code/shop", "main", true)]))]);
        let all = with(&next, &gone);
        assert_eq!(ids(&all), [["fix"], ["shop"]], "no worktree of it any more");
        assert!(next.clone().note_hosts(&all, false));
    }

    /// The disk of a server's project was not there for one listing: what the user called its worktrees
    /// went for good.
    #[test]
    fn a_server_s_folder_that_is_away_keeps_what_hangs_below_it() {
        let fix = "ssh:p1:/srv/api.worktrees/fix";
        let api = entry("api", "ssh:p1:/srv/api");
        let c = workspaces(vec![entry("fix", fix), api.clone()]);
        let rows = vec![row("ssh:p1:/srv/api", "main", true), row(fix, "fix", false)];
        let mut kept = Kept::default();
        let with = |config: &Config, kept: &Kept, listing: Listing| {
            let listings = listed(vec![("ssh:p1:/srv/api", listing)]);
            let look =
                Look { config, listings: &listings, used: &[], kept, home: HOME, windows: false };
            build(&look)
        };
        let all = with(&c, &kept, repo(rows.clone()));
        assert_eq!(ids(&all), [["api", "fix"]]);
        assert!(kept.note_hosts(&all, false));
        kept.set_name(fix, "Header", false);
        kept.topic_mut(fix, false).branch = Some("fix".into());
        kept.turn_checkout(fix, false, false);
        kept.set_name("ssh:p2:/srv/old", "Old", false);
        let before = kept.clone();
        let away = with(&c, &kept, Listing { state: GitState::Folder, ..repo(Vec::new()) });
        kept.prune(&away, true, HOME, false);
        assert!(!kept.note_hosts(&away, false));
        // Another server's is gone.
        assert_eq!(kept.names.len(), 1);
        assert_eq!((&kept.topics, &kept.hosts), (&before.topics, &before.hosts));
        assert!(kept.lists_panes(fix, false, false));
        // A listing without it says that it is gone.
        let gone = with(&workspaces(vec![api]), &kept, repo(rows[..1].to_vec()));
        kept.prune(&gone, true, HOME, false);
        assert!(kept.names.is_empty() && kept.topics.is_empty());
        assert_eq!(kept.lists, Folds::default());
    }

    /// A project on another folder takes along what is kept by the folders in it.
    #[test]
    fn what_is_kept_by_a_folder_goes_along_with_it() {
        let mut kept = Kept::default();
        kept.set_name("C:/Code/Shop/fix", "Header", true);
        kept.topic_mut("D:\\docs", true).fixed = true;
        kept.turn_checkout("C:\\Code\\Shop\\fix", false, true);
        kept.turn_checkout("C:\\Code\\Shop", true, true);
        kept.drafts.begin("C:\\Code\\Shop\\try", true);
        kept.move_folders(|f| crate::path_links::remap_path(f, "C:\\code\\shop", "D:\\Shop"), true);
        assert_eq!(kept.name_of("D:\\Shop\\fix", true), Some("Header"));
        assert!(kept.topic_of("D:\\docs", true).is_some());
        assert!(kept.lists_panes("D:\\Shop\\Fix", false, true));
        assert!(!kept.lists_panes("D:/Shop", true, true));
        assert!(kept.drafts.of("D:\\Shop\\try", true).is_some());
    }

    /// Only a trusted repository's own root shows its worktrees.
    #[test]
    fn a_folder_that_is_no_open_repository_has_one_checkout() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        for state in [GitState::Folder, GitState::Untrusted, GitState::Unsafe, GitState::Unknown] {
            let all = built(&c, &listed(vec![("/code/shop", Listing { state, ..shop() })]));
            assert_eq!((all[0].git, folders(&all[0])), (state, vec!["/code/shop"]));
            assert_eq!(all[0].checkouts[0].branch.as_deref(), Some("main"));
        }
    }

    #[test]
    fn every_entry_of_a_full_config_is_in_exactly_one_project() {
        let folders =
            ["/code/shop", "/code/shop.worktrees/fix", HOME, "", "/code/shop/api", "/notes"];
        let all: Vec<Value> =
            (0..50).map(|n| entry(&format!("w{n}"), folders[n % folders.len()])).collect();
        let c = workspaces(all);
        // Each claims to be the other's main checkout: a damaged answer.
        let odd = repo(vec![row("/notes", "a", true), row("/code/shop", "b", false)]);
        let mut crossed = shop();
        crossed.rows.push(row("/notes", "c", false));
        for listings in [
            HashMap::new(),
            listed(vec![("/code/shop", shop())]),
            listed(vec![("/code/shop", crossed), ("/notes", odd)]),
        ] {
            let projects = built(&c, &listings);
            let mut got: Vec<&String> = projects.iter().flat_map(|p| &p.entries).collect();
            let mut saved: Vec<&String> = projects
                .iter()
                .flat_map(|p| p.checkouts.iter().flat_map(|c| c.saved.iter().map(|s| &s.id)))
                .collect();
            got.sort();
            saved.sort();
            assert_eq!(got, saved);
            got.dedup();
            assert_eq!(got.len(), 50);
        }
    }

    #[test]
    fn a_tab_finds_the_deepest_checkout_and_none_in_the_home_folder() {
        let c = workspaces(vec![
            entry("home", HOME),
            entry("shop", "/code/shop"),
            entry("api", "/code/shop/api"),
        ]);
        let all = built(&c, &listed(vec![("/code/shop", shop())]));
        assert_eq!(at(&all, None, None, "/code/shop/api/src"), Some((2, 0)));
        assert_eq!(at(&all, None, None, "/code/shop/web"), Some((1, 0)));
        assert_eq!(at(&all, None, None, "/code/shop.worktrees/fix/web"), Some((1, 1)));
        assert_eq!(at(&all, None, None, HOME), None);
        assert_eq!(at(&all, None, None, "/home/u/x"), None);
        assert_eq!(at(&all, None, None, ""), None);
        // A tab that shows an entry is where the entry is, whatever else it says.
        let elsewhere = Place::here("/code/shop", "/code/shop");
        assert_eq!(at(&all, Some("home"), Some(&elsewhere), "/code/shop"), Some((0, 0)));
        // The entry is gone: by what is left.
        assert_eq!(at(&all, Some("gone"), Some(&elsewhere), ""), Some((1, 0)));
    }

    #[test]
    fn a_place_holds_when_the_projects_around_it_change() {
        let fix = Place::here("/code/shop", "/code/shop.worktrees/fix");
        let c = workspaces(vec![entry("shop", "/code/shop"), entry("api", "/code/shop/api")]);
        let used = std::slice::from_ref(&fix);
        // Before git answered the row is there already, and not called gone.
        let all = built_with(&c, &HashMap::new(), used, &[]);
        assert_eq!(folders(&all[0]), ["/code/shop", "/code/shop.worktrees/fix"]);
        assert!(!all[0].checkouts[1].gone);
        // By its place, not by the folder it runs in.
        assert_eq!(at(&all, None, Some(&fix), "/code/shop/api"), Some((0, 1)));
        // Its project removed: loose, until a project has that folder again.
        let others = built_with(
            &workspaces(vec![entry("api", "/code/shop/api")]),
            &HashMap::new(),
            used,
            &[],
        );
        assert_eq!(at(&others, None, Some(&fix), "/code/shop/api"), None);
        let own = workspaces(vec![entry("x", "/x"), entry("fix", "/code/shop.worktrees/fix")]);
        let own = built_with(&own, &HashMap::new(), used, &[]);
        assert_eq!(at(&own, None, Some(&fix), ""), Some((1, 0)));
        assert!(
            place_at(&own, (1, 0), false)
                .unwrap()
                .same(&Place::here("/code/shop.worktrees/fix", "/code/shop.worktrees/fix/"), false)
        );
    }

    /// Each of several projects on the home folder keeps the tabs opened in it.
    #[test]
    fn projects_that_share_the_home_folder_keep_their_own_tabs() {
        let c = workspaces(vec![entry("router", HOME), entry("server", HOME)]);
        let all = built(&c, &HashMap::new());
        let second = place_at(&all, (1, 0), false).unwrap();
        let back = Place::from_json(&second.to_json()).unwrap();
        assert_eq!(at(&all, None, Some(&back), HOME), Some((1, 0)));
        assert_eq!(back.from, None);
        let taken = Place { from: Some("/code/shop".into()), ..second.clone() };
        assert_eq!(Place::from_json(&taken.to_json()).unwrap().from, taken.from);
        assert!(!second.same(&place_at(&all, (0, 0), false).unwrap(), false));
    }

    #[test]
    fn a_failed_listing_keeps_its_rows_and_a_gone_worktree_stays_with_its_tab() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        let old = Place::here("/code/shop", "/code/shop.worktrees/old");
        let used = std::slice::from_ref(&old);
        let failed = Listing { error: Some("timed out".into()), ..shop() };
        let all = built_with(&c, &listed(vec![("/code/shop", failed)]), used, &[]);
        assert_eq!(all[0].checkouts.len(), 3);
        assert!(!all[0].checkouts[2].gone, "nobody knows while git does not answer");
        let listings = listed(vec![("/code/shop", shop())]);
        let all = built_with(&c, &listings, used, &[]);
        assert_eq!((all[0].checkouts.len(), all[0].checkouts[2].gone), (3, true));
        assert_eq!(folders(&built(&c, &listings)[0]).len(), 2, "without a tab the row goes");
    }

    #[test]
    fn the_dragged_order_comes_first_then_the_pinned_ones() {
        let mut pinned = entry("d", "/d");
        pinned["pinned"] = json!(true);
        let c = workspaces(vec![
            entry("a", "/a"),
            entry("b", "/b"),
            entry("c", "/c"),
            pinned,
            entry("e", "/c"),
        ]);
        let order = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let lead = |order: &[String]| -> Vec<String> {
            built_with(&c, &HashMap::new(), &[], order).into_iter().map(|p| p.id).collect()
        };
        assert_eq!(lead(&[]), ["d", "a", "b", "c"]);
        // `e` led its project when the user dragged it; `gone` is none any more.
        assert_eq!(lead(&order(&["gone", "e", "b"])), ["c", "b", "d", "a"]);
        // The first drag pins the order as it was shown.
        let shown = built_with(&c, &HashMap::new(), &[], &[]);
        let mut kept = Kept::default();
        kept.move_project(&shown, "d", "b");
        assert_eq!(kept.order, ["a", "b", "d", "c"]);
        kept.move_project(&built_with(&c, &HashMap::new(), &[], &kept.order), "c", "a");
        assert_eq!(kept.order, ["c", "a", "b", "d"]);
    }

    #[test]
    fn what_the_device_keeps_of_the_projects_reads_back_and_drops_what_is_gone() {
        let c = workspaces(vec![entry("shop", "/code/shop"), entry("api", "/code/shop")]);
        let all = built(&c, &listed(vec![("/code/shop", shop())]));
        let mut kept = Kept { order: vec!["shop".into(), "gone".into()], ..Kept::default() };
        kept.fold(&all[0], true);
        kept.turn_checkout("/code/shop.worktrees/fix/", false, false);
        kept.turn_checkout("/code/old", true, false);
        kept.lists.set(OTHER_TABS.into(), false, true);
        kept.set_picture(&all[0], Some("shop.png".into()));
        kept.pictures.push(("gone".into(), "gone.png".into()));
        let setup = Setup::new([".env".to_owned()], "npm ci");
        kept.set_setup(&all[0], Setup::default());
        kept.set_setup(&all[0], setup.clone());
        kept.setups.push(("gone".into(), Setup::default()));
        kept.set_name("/code/shop.worktrees/fix/", " Header ", false);
        kept.set_name("/code/old", "Old", false);
        let ui = |kept: &Kept| config(json!({"ui": {"projects": kept.to_json()}}));
        assert_eq!(Kept::load(&ui(&kept)), kept);
        // The lead went: the fold is the project's still.
        let rest = built(&workspaces(vec![entry("api", "/code/shop")]), &HashMap::new());
        assert!(kept.is_folded(&all[0]) && !kept.is_folded(&rest[0]));
        assert_eq!([&all[0], &rest[0]].map(|p| kept.picture_of(p)), [Some("shop.png"), None]);
        kept.fold(&all[0], false);
        assert!(kept.folded.is_empty());
        // A folder goes only once git said what there is.
        kept.prune(&all, false, HOME, false);
        assert_eq!((kept.order.len(), kept.names.len()), (1, 2));
        kept.prune(&all, true, HOME, false);
        assert_eq!(kept.names, [("/code/shop.worktrees/fix/".to_owned(), "Header".to_owned())]);
        let unfolded = vec!["/code/shop.worktrees/fix".to_owned()];
        assert!(kept.lists_panes("/code/shop.worktrees/fix/", false, false));
        assert_eq!(kept.lists, Folds { open: unfolded, shut: vec![OTHER_TABS.into()] });
        assert_eq!(kept.pictures, [("shop".to_owned(), "shop.png".to_owned())]);
        assert_eq!(kept.setups, [("shop".to_owned(), setup.clone())]);
        assert_eq!([&all[0], &rest[0]].map(|p| kept.setup_of(p)), [Some(&setup), None]);
        kept.set_picture(&all[0], None);
        assert_eq!(kept.picture_of(&all[0]), None);
        let listings = listed(vec![("/code/shop", shop())]);
        let look = Look {
            config: &c,
            listings: &listings,
            used: &[],
            kept: &kept,
            home: HOME,
            windows: false,
        };
        assert_eq!(label(&build(&look), (0, 1)), "shop \u{b7} Header");
        kept.set_name("/code/shop.worktrees/fix", " ", false);
        assert!(kept.names.is_empty(), "blank brings the branch back");
        // A damaged one reads as far as it goes.
        let odd = json!({"ui": {"projects": {"order": ["b", 3, "a"], "folded": 1, "names": []}}});
        assert_eq!(
            Kept::load(&config(odd)),
            Kept { order: vec!["b".into(), "a".into()], ..Kept::default() }
        );
        assert_eq!(Kept::load(&config(json!({"ui": {"projects": "x"}}))), Kept::default());
        // The folds of a version whose checkouts all listed their panes say nothing now.
        let old = json!({"ui": {"projects": {"foldedCheckouts": ["/code/shop"]}}});
        assert_eq!(Kept::load(&config(old)), Kept::default());
    }

    #[test]
    fn a_row_says_what_is_up_with_its_folder() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        let of = |state, at, missing| {
            let mut listing = Listing { state, ..shop() };
            listing.rows[1].gone = true;
            Trouble::of(&built(&c, &listed(vec![("/code/shop", listing)]))[0], at, missing)
        };
        assert_eq!(of(GitState::Repo, 0, false), None);
        assert_eq!(of(GitState::Repo, 1, true), Some(Trouble::Gone));
        assert_eq!(of(GitState::Untrusted, 0, false), Some(Trouble::Untrusted));
        assert_eq!(of(GitState::Untrusted, 0, true), Some(Trouble::Missing), "nothing to trust");
        assert_eq!(of(GitState::Unknown, 0, false), None);
    }

    #[test]
    fn a_project_lists_a_few_idle_checkouts_and_all_in_use() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        let with = |worktrees: usize| {
            let mut rows = vec![row("/code/shop", "main", true)];
            rows.extend((1..=worktrees).map(|n| row(&format!("/w/{n}"), "b", false)));
            built(&c, &listed(vec![("/code/shop", repo(rows))])).remove(0)
        };
        let none = |_| false;
        let twelve = with(12);
        assert_eq!(shown_checkouts(&twelve, None, none, false), (vec![0, 1, 2, 3, 4, 5], 7));
        let open = |i| i == 2 || i == 11;
        assert_eq!(shown_checkouts(&twelve, None, open, false), (vec![0, 1, 2, 3, 4, 5, 6, 11], 5));
        assert_eq!(shown_checkouts(&twelve, None, none, true).0.len(), 13);
        assert_eq!(
            shown_checkouts(&with(6), None, none, false),
            ((0..7).collect(), 0),
            "not \"1 more\""
        );
        let chosen = |i| shown_checkouts(&twelve, Some(i), none, false);
        assert_eq!(chosen(2), (vec![0, 1, 2, 3, 4, 5], 7), "a click moved the rows");
        assert_eq!(chosen(9), (vec![0, 1, 2, 3, 4, 5, 9], 6));
    }

    #[test]
    fn an_entry_of_one_plain_terminal_is_bare() {
        let with = |key: &str, v: Value| {
            let mut w = entry("a", "/a");
            w[key] = v;
            is_bare(&w)
        };
        let leaf = |extra: Value| {
            let mut leaf = json!({"type": "leaf", "id": "pane-1", "cwd": "/a", "name": "Otto"});
            leaf.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            with("tree", leaf)
        };
        assert!(is_bare(&entry("a", "/a")));
        // As an older device leaves one it opened, an agent's title on its pane.
        assert!(leaf(json!({"accountId": "x"})));
        assert!(leaf(json!({"name": "Fix login", "nameBy": {"name": "Fix login", "by": "title"}})));
        assert!(!with("startCommand", json!("npm run dev")));
        assert!(!with("grid", json!({"rows": 1, "cols": 2})));
        assert!(!leaf(json!({"startCommand": "claude"})));
        assert!(!leaf(json!({"ssh": {"kind": "profile", "id": "p"}})));
        assert!(!leaf(json!({"browser": {"url": "http://localhost:3000"}})));
        assert!(!leaf(json!({"name": "Server"})));
    }

    #[test]
    fn a_label_names_the_project_and_its_checkout() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        assert_eq!(label(&built(&c, &HashMap::new()), (0, 0)), "shop");
        let mut listing = shop();
        let detached =
            Checkout { head: Some("1a2b3c4d5e".into()), branch: None, ..row("/w", "", false) };
        listing.rows.push(detached);
        listing.rows.push(Checkout { branch: Some("x\u{202e}y".into()), ..row("/x", "", false) });
        let all = built_with(
            &c,
            &listed(vec![("/code/shop", listing)]),
            &[Place::here("/code/shop", "/old/cart/")],
            &[],
        );
        let labels: Vec<String> = (0..5).map(|c| label(&all, (0, c))).collect();
        assert_eq!(
            labels,
            [
                "shop \u{b7} main",
                "shop \u{b7} fix",
                "shop \u{b7} cart",
                "shop \u{b7} 1a2b3c4",
                "shop \u{b7} x\\u{202E}y"
            ]
        );
    }

    /// A worktree goes by the user's name for it, else by what the first agent in it works on, else
    /// by its branch. Kept on this device, for the worktrees alone.
    #[test]
    fn a_worktree_is_named_by_its_first_agent_until_the_user_does() {
        let c = workspaces(vec![entry("shop", "/code/shop")]);
        let mut listing = shop();
        listing.rows.push(row("/code/shop.worktrees/work-1", "work-1", false));
        let listings = listed(vec![("/code/shop", listing)]);
        let (fix, new) = ("/code/shop.worktrees/fix", "/code/shop.worktrees/work-1");
        let here = Place::here("/code/shop", new);
        let names = |kept: &Kept, used: &[Place]| {
            let look =
                Look { config: &c, listings: &listings, used, kept, home: HOME, windows: false };
            let checkouts = build(&look).remove(0).checkouts;
            let name = |c: &Checkout| checkout_name(c, false).unwrap_or_default();
            checkouts.iter().map(name).collect::<Vec<_>>()
        };
        let mut kept = Kept::default();
        kept.topic_mut(new, false).branch = Some("work-1".into());
        assert_eq!(names(&kept, &[]), ["main", "fix", "work-1"], "nothing works in it");
        assert_eq!(names(&kept, std::slice::from_ref(&here)), ["main", "fix", NEW_WORK]);

        let of = |id: &str| ("claude".to_owned(), id.to_owned());
        let nobody = |_: &Conversation| false;
        for folder in [fix, new, "/code/shop"] {
            assert!(kept.claim(folder, &of("a"), nobody, false));
        }
        assert!(!kept.claim(new, &of("b"), |_| true, false), "a second agent");
        assert!(kept.name_by(&of("a"), "Fix login", false));
        assert!(!kept.name_by(&of("a"), "Another title", false), "later titles change nothing");
        assert!(!kept.name_by(&of("b"), "Mine", true), "not its agent");
        assert_eq!(names(&kept, std::slice::from_ref(&here)), ["main", "Fix login", "Fix login"]);
        assert!(kept.name_by(&of("a"), "Login", true), "its own word");
        assert!(!kept.claim(new, &of("b"), nobody, false), "it has its name");

        // The user's name is over it, and gone again leaves it.
        kept.set_name(new, " Mine ", false);
        assert_eq!(names(&kept, std::slice::from_ref(&here)), ["main", "Login", "Mine"]);
        kept.set_name(new, "", false);
        // A branch the user chose is a name of theirs.
        kept.topic_mut(fix, false).fixed = true;
        assert_eq!(names(&kept, std::slice::from_ref(&here)), ["main", "fix", "Login"]);
        let saved = config(json!({"ui": {"projects": kept.to_json()}}));
        assert_eq!(Kept::load(&saved), kept);

        // One that ended without a word gives way.
        let mut kept = Kept::default();
        assert!(
            kept.claim(new, &of("a"), nobody, false) && kept.claim(new, &of("b"), nobody, false)
        );
        assert!(kept.name_by(&of("b"), "Cart", false) && !kept.name_by(&of("a"), "Old", false));
        kept.prune(&built(&c, &HashMap::new()), true, HOME, false);
        assert!(kept.topics.is_empty(), "the worktree is gone");
    }

    /// A project that was removed by mistake is again where it was and as it was, and what the user
    /// changed meanwhile stays.
    #[test]
    fn a_project_that_comes_back_is_as_it_was() {
        let named = |folder: &str, name: &str| (folder.to_owned(), name.to_owned());
        let topic = |name: &str| Topic { name: Some(name.into()), ..Topic::default() };
        let was = Kept {
            order: ["docs", "shop", "api"].map(String::from).into(),
            folded: vec!["shop".into(), "docs".into()],
            lists: Folds { open: vec!["/w/cart".into(), "/w/other".into()], shut: vec![] },
            names: vec![named("/w/cart", "Cart"), named("/w/other", "Other")],
            topics: vec![("/w/cart".into(), topic("The cart"))],
            hosts: vec![named("/w/cart", "/code/shop")],
            pictures: vec![named("shop", "shop.png"), named("docs", "docs.png")],
            setups: vec![("shop".into(), Setup::new([], "npm ci"))],
            drafts: Drafts::default(),
            never: Vec::new(),
            heard: Vec::new(),
        };
        let mut now = Kept {
            order: ["docs", "api"].map(String::from).into(),
            names: vec![named("/w/other", "New name")],
            ..Kept::default()
        };
        now.take_back(&was, &["shop".into()], &["/code/shop", "/w/cart"], false);
        let want = Kept {
            folded: vec!["shop".into()],
            lists: Folds { open: vec!["/w/cart".into()], shut: vec![] },
            names: vec![named("/w/other", "New name"), named("/w/cart", "Cart")],
            pictures: vec![named("shop", "shop.png")],
            ..was.clone()
        };
        assert_eq!(now, want);
        now.take_back(&was, &["shop".into()], &["/code/shop", "/w/cart"], false);
        assert_eq!(now, want, "twice");
    }

    #[test]
    fn a_new_name_the_user_answered_stays_answered() {
        let names = |n: usize| ("github.com/a/shop".to_owned(), format!("github.com/a/store-{n}"));
        let mut kept = Kept::default();
        assert!(kept.to_json().get("never").is_none(), "not a word where there is none");
        for n in [0, 1, 0] {
            kept.never_again(names(n));
        }
        assert_eq!(kept.never, [names(1), names(0)]);
        kept.heard_of(names(7));
        let load = |kept: &Kept| Kept::load(&config(json!({"ui": {"projects": kept.to_json()}})));
        assert_eq!(load(&kept), kept);
        // It stands beside the rest, which an older version writes anew without it.
        let (rest, more) = Kept::apart(kept.to_json());
        assert_eq!((rest.get("never"), rest.get("heard")), (None, None));
        let both = config(json!({"ui": {"projects": rest, "projectsMore": more}}));
        assert_eq!(Kept::load(&both), kept);
        (0..60).for_each(|n| kept.never_again(names(n)));
        assert_eq!((kept.never.len(), &kept.never[49]), (NAMES_KEPT, &names(59)));
        let odd = config(json!({"ui": {"projects": {"never": [["a"], 3, "ab", ["a", "b"]]}}}));
        assert_eq!(Kept::load(&odd).never, [("a".to_owned(), "b".to_owned())]);
    }

    #[test]
    fn a_tabs_panes_take_their_entrys_command_or_the_leads_shell() {
        let mut lead = entry("shop", "/code/shop");
        lead["shell"] = json!("wsl");
        lead["startCommand"] = json!("npm run dev");
        let mut agents = entry("agents", "/code/shop");
        agents["startCommand"] = json!("claude");
        let c = workspaces(vec![lead, agents]);
        let ids = ["shop".to_owned(), "agents".to_owned()];
        let picks = |own: Option<&str>, ids: &[String]| {
            let l = launch_of(&c, own, ids);
            (l.shell, l.start_command, l.project)
        };
        // The Library goes by the whole project, whichever of its entries the tab shows.
        let project = ids.to_vec();
        assert_eq!(picks(Some("agents"), &ids), (None, Some("claude".into()), project.clone()));
        assert_eq!(picks(None, &ids), (Some("wsl".into()), None, project));
        assert_eq!(launch_of(&c, None, &[]), PaneLaunch::default());
    }

    #[test]
    fn a_tab_without_an_about_of_its_own_has_the_leads() {
        let c = config(json!({"workspaceAbout": [
            {"id": "shop", "text": "The shop"}, {"id": "agents", "text": "Its agents"}
        ]}));
        let ids = ["shop".to_owned(), "agents".to_owned(), "plain".to_owned()];
        let nobody = |_: &str| false;
        assert_eq!(about_entry(&c, Some("agents"), &ids, nobody), Some("agents"));
        assert_eq!(about_entry(&c, Some("plain"), &ids, nobody), Some("shop"));
        assert_eq!(about_entry(&c, None, &ids, nobody), Some("shop"));
        assert_eq!(about_entry(&c, None, &[], nobody), None);
        assert_eq!(about_entry(&c, Some("plain"), &ids, |id| id == "shop"), Some("plain"));
    }
}
