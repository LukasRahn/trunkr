//! The Ctrl+K picker (#16): one list for everything a user opens by name — folders and favorites,
//! projects with their saved tabs and worktrees, servers (SSH profiles and `~/.ssh/config`
//! aliases), actions, the pages and rows of Settings, and the panes open now (#276). Pure: which
//! entries exist, which rows a query shows in which order, and how the keyboard moves over them.
//!
//! An SSH entry carries a reference (a profile id or a config alias) and a display line, never
//! connection data. The one exception is the ad-hoc entry, `@user@host:port`: it carries that
//! destination and nothing else, checked as main checks it before a spawn.

use crate::doc_tabs::DocKind;
use crate::home::{path_key, same_path, short_path};
use crate::js::js_space;
use crate::layout::PaneId;
use crate::projects::{Project, Saved, branch_name, checkout_name, place_at};
use crate::sftp::visible_name;
use crate::ssh::{Destination, SshRef, adhoc_allowed, parse_destination};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// What Enter on an entry opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Folder {
        path: String,
        fav: bool,
    },
    /// A project, by the id of its lead.
    Project {
        id: String,
    },
    /// A saved tab that is not its project's lead, by its entry's id.
    SavedTab {
        id: String,
    },
    /// A worktree of a project, as a [`Place`](crate::projects::Place) names it.
    Checkout {
        project: String,
        folder: String,
    },
    /// `dest`: what Backspace puts into the field ([`ssh_backspace_fill`]): `user@host:port` for a
    /// profile, the alias for a config host.
    Ssh {
        reference: SshRef,
        dest: String,
    },
    Action {
        id: &'static str,
        keywords: &'static str,
    },
    /// A page an agent wrote, by its id. Only what is typed finds one.
    Page {
        id: String,
    },
    /// An installed agent to start where the user is, by its id. Listed with the actions.
    NewAgent {
        id: String,
    },
    /// A page of Settings, or a row on one, by its id there.
    Setting {
        page: &'static str,
        row: Option<&'static str>,
    },
    /// An open pane; `needs_you`: it is blocked on the user. `agent`: what runs in it, empty for
    /// none, a name of the pane as good as its own. `beside`: its state and its tab, which find it
    /// too.
    Pane {
        id: PaneId,
        needs_you: bool,
        agent: String,
        beside: String,
    },
    /// An open web page, by its pane.
    WebPage {
        id: PaneId,
    },
    /// An open document. `place`: its checkout, which finds it too.
    Document {
        kind: DocKind,
        place: String,
    },
    /// A file of the folder in front: that one's Files key, and the way from there. The line and
    /// the column are typed behind its name. `fit`: how well it answers, as it was found.
    File {
        folder: String,
        path: String,
        line: Option<u32>,
        col: Option<u32>,
        fit: Fit,
    },
    /// An earlier conversation of `agent`'s. `beside`: what was asked in it, which finds it too.
    Talk {
        agent: String,
        beside: String,
    },
    /// All the files that answer what is typed.
    AllFiles,
    /// What is typed looked for in the files, or in all that was said.
    InFiles,
    InTalks,
}

/// How well an entry answers what was typed, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// It is called that.
    Name,
    /// Words of its name begin so.
    Words,
    /// Its name has it somewhere.
    Part,
    /// Its row says it, or what finds it beside that.
    Row,
    /// A word of ours finds it.
    Ours,
    /// Its name has but the letters. It is listed, but never what Enter does.
    Loose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Stable across opens and unique in the list: the recent-use list stores it.
    pub key: String,
    pub label: String,
    /// The second line: a path, `user@host:port`, …; searched along with the label.
    pub detail: String,
    pub target: Target,
}

impl Entry {
    /// What a tab opened from this entry is called: an ad-hoc connection by its destination, not
    /// by its "Connect to …" row label.
    pub fn tab_name(&self) -> &str {
        match &self.target {
            Target::Ssh { reference: SshRef::Adhoc(_), dest } => dest,
            _ => &self.label,
        }
    }

    fn kind(&self) -> Kind {
        match self.target {
            Target::Folder { .. } => Kind::Folder,
            Target::Project { .. } => Kind::Project,
            Target::SavedTab { .. } => Kind::Saved,
            Target::Checkout { .. } => Kind::Checkout,
            Target::Ssh { .. } => Kind::Server,
            Target::Setting { .. } => Kind::Setting,
            Target::Page { .. } => Kind::Page,
            Target::Action { .. } | Target::NewAgent { .. } => Kind::Action,
            Target::Pane { .. } => Kind::Pane,
            Target::WebPage { .. } => Kind::WebPage,
            Target::Document { .. } => Kind::Document,
            Target::File { .. } | Target::AllFiles | Target::InFiles => Kind::File,
            Target::Talk { .. } | Target::InTalks => Kind::Talk,
        }
    }

    fn needs_you(&self) -> bool {
        matches!(self.target, Target::Pane { needs_you: true, .. })
    }

    /// What its row does not say and finds it all the same, and whether these are single words of
    /// ours.
    fn beside(&self) -> (&str, bool) {
        match &self.target {
            Target::Action { keywords, .. } => (keywords, true),
            Target::NewAgent { .. } => (AGENT_KEYWORDS, true),
            Target::Pane { beside, .. } => (beside, false),
            // Its row says `~`: a whole path that was pasted finds it too.
            Target::Folder { path, .. } => (path, false),
            // Once more after its project's name: "shop header" finds it as "header shop" does.
            Target::SavedTab { .. } | Target::Checkout { .. } => (&self.label, false),
            Target::Document { place, .. } => (place, false),
            Target::Talk { beside, .. } => (beside, false),
            _ => ("", false),
        }
    }

    fn search_key(&self) -> String {
        let parts = [self.label.as_str(), self.detail.as_str(), self.beside().0];
        parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
    }

    /// How well it answers `text`; `None`: not at all. One of our own words beside the row counts
    /// once it is there whole or to its fourth letter: until then nobody sees why the row is listed
    /// ("hor" is no "horizontal" yet).
    fn fit(&self, text: &str) -> Option<Fit> {
        if matches!(self.target, Target::Ssh { reference: SshRef::Adhoc(_), .. }) {
            return Some(Fit::Name);
        }
        if let Target::File { fit, .. } = &self.target {
            return Some(*fit);
        }
        let slashes = |text: &str| text.to_lowercase().replace('\\', "/");
        let typed = slashes(text);
        let words: Vec<&str> = typed.split_whitespace().collect();
        if words.is_empty() {
            return None;
        }
        let label = self.label.to_lowercase();
        let agent = match &self.target {
            Target::Pane { agent, .. } => agent.to_lowercase(),
            _ => String::new(),
        };
        let whole = words.join(" ");
        if whole == label.trim_end_matches('\u{2026}') || whole == agent {
            return Some(Fit::Name);
        }
        let name = format!("{label} {agent}");
        if words.iter().all(|word| begins_a_word(&name, word)) {
            return Some(Fit::Words);
        }
        if words.iter().all(|word| name.contains(word)) {
            return Some(Fit::Part);
        }
        let (beside, ours) = self.beside();
        let beside = slashes(beside);
        let row = format!("{name} {}", slashes(&self.detail));
        let is_ours = |word: &str| {
            let long = word.chars().count() >= 4;
            ours && beside
                .split_whitespace()
                .any(|one| one == word || long && one.starts_with(word))
        };
        if words.iter().all(|word| row.contains(word) || !ours && beside.contains(word)) {
            return Some(Fit::Row);
        }
        // What Settings found in a line under a row or behind its ⓘ is not in the entry.
        let setting = matches!(self.target, Target::Setting { .. });
        if setting || words.iter().all(|word| row.contains(word) || is_ours(word)) {
            return Some(Fit::Ours);
        }
        (has_letters(&label, &typed) || has_letters(&agent, &typed)).then_some(Fit::Loose)
    }
}

/// Whether a word of `name` begins with `word`.
pub(crate) fn begins_a_word(name: &str, word: &str) -> bool {
    let begins = |(at, _): (usize, &str)| {
        name[..at].chars().next_back().is_none_or(|before| !before.is_alphanumeric())
    };
    name.match_indices(word).any(begins)
}

/// Whether the letters `typed` begin words of `name`, in their order ("newt": new worktree), or lie
/// close together in one word that begins with the first of them ("setings").
pub(crate) fn has_letters(name: &str, typed: &str) -> bool {
    let typed = || typed.chars().filter(|c| !c.is_whitespace());
    // Most names of a folder do not even have them in their order: those cost no more than this.
    let mut letters = name.chars();
    if !typed().all(|c| letters.any(|letter| letter == c)) {
        return false;
    }
    let typed: Vec<char> = typed().collect();
    let words: Vec<Vec<char>> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.chars().collect())
        .collect();
    // Which of the first letters typed the words so far can begin with.
    let mut reached = vec![false; typed.len() + 1];
    reached[0] = true;
    for word in &words {
        for at in (0..typed.len()).rev().filter(|&at| reached[at]).collect::<Vec<_>>() {
            let same = typed[at..].iter().zip(word).take_while(|(a, b)| a == b).count();
            reached[at + 1..=at + same].fill(true);
        }
    }
    let close = |word: &Vec<char>| {
        let mut rest = typed.iter().peekable();
        let end = word.iter().take_while(|c| rest.next_if_eq(c).is_some() || rest.peek().is_some());
        let end = end.count();
        word[0] == typed[0] && rest.peek().is_none() && end <= typed.len() * 2
    };
    match typed.len() {
        0 | 1 => false,
        2 => reached[2],
        count => reached[count] || words.iter().any(close),
    }
}

/// In the order in which kinds that answer a query as well as each other stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Pane,
    WebPage,
    Document,
    Action,
    Setting,
    Project,
    Saved,
    Checkout,
    Page,
    File,
    Talk,
    Folder,
    /// Last: Enter on one connects to it.
    Server,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Folder => "Folders",
            Kind::Project => "Projects",
            Kind::Saved => "Saved tabs",
            Kind::Checkout => "Worktrees",
            Kind::Page => "Pages",
            Kind::Server => "Servers",
            Kind::Action => "Actions",
            Kind::Setting => "Settings",
            Kind::Pane => "Panes",
            Kind::WebPage => "Web pages",
            Kind::Document => "Documents",
            Kind::File => "Files",
            Kind::Talk => "Conversations",
        }
    }
}

/// `config` without the favorite at `path`. No list the user adds to: what is there came with an
/// older version, and can go.
pub fn without_favorite(config: &Map<String, Value>, path: &str) -> Map<String, Value> {
    let mut next = config.clone();
    if let Some(favorites) = next.get_mut("favorites").and_then(Value::as_array_mut) {
        favorites.retain(|f| f.get("path").and_then(Value::as_str) != Some(path));
    }
    next
}

pub struct Favorite {
    pub label: String,
    pub path: String,
}

pub struct SshProfile {
    pub id: String,
    pub name: String,
    pub dest: Destination,
}

pub struct SshGroup {
    pub name: String,
    pub member_ids: Vec<String>,
}

/// A pane open now, in its tab or out in a window of its own.
pub struct OpenPane {
    pub id: PaneId,
    pub name: String,
    /// The agent that runs in it; empty for none.
    pub agent: String,
    pub tab: String,
    /// Its project and checkout, or its folder in a tab of no project.
    pub place: String,
    /// Its agent's state in a word; empty for none.
    pub state: &'static str,
    /// Blocked on the user.
    pub needs_you: bool,
}

/// What the list is built from, read off the config by the caller.
pub struct Sources<'a> {
    pub favorites: &'a [Favorite],
    /// Folder recents, most recent first.
    pub recents: &'a [String],
    /// As the sidebar has them, with the folder each has on this device (#1219).
    pub projects: &'a [Project],
    /// The user's home folder. A project on it stands for no folder: each entry there is its own.
    pub home: &'a str,
    pub windows: bool,
    pub ssh_profiles: &'a [SshProfile],
    pub ssh_groups: &'a [SshGroup],
    /// Host aliases from `~/.ssh/config`.
    pub config_hosts: &'a [String],
    /// The installed agents, `(id, name)`: `New agent: <name>`, before the actions.
    pub agents: &'a [(&'a str, &'a str)],
    /// The actions the current state allows ([`available_actions`]).
    pub actions: &'a [&'static ActionDef],
    pub panes: &'a [OpenPane],
}

/// The heading over blocked panes.
pub const NEEDS_YOU: &str = "Needs you";

/// How many recently used entries lead the list before anything is typed.
pub const RECENT_MAX: usize = 5;
/// So many pages are listed, the best first: the list of all pages has the rest.
pub const PAGES_MAX: usize = 5;
/// How many keys the recent-use list keeps (more than it shows: some go stale).
pub const MRU_MAX: usize = 30;

/// The last segment of a path, `/` for the root and `terminal` for none.
pub fn label_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(seg) if !seg.is_empty() => seg.to_string(),
        _ if cwd.is_empty() => "terminal".into(),
        _ => "/".into(),
    }
}

/// An SSH target's key in the recent-use list.
pub fn ssh_key(reference: &SshRef) -> String {
    match reference {
        SshRef::Profile { id } => format!("ssh:p:{id}"),
        SshRef::ConfigHost { host } => format!("ssh:c:{host}"),
        SshRef::Adhoc(d) => format!("ssh:a:{}", d.text()),
    }
}

fn entry(key: String, label: String, detail: String, target: Target) -> Entry {
    Entry { key, label, detail, target }
}

/// The projects, those the sidebar shows first, then their saved tabs, then their worktrees. What
/// was a workspace of its own is found by its name: as the project it leads, or as a saved tab.
fn project_entries(src: &Sources, out: &mut Vec<Entry>) {
    let Sources { projects, home, windows, ssh_profiles, .. } = *src;
    let (shown, hidden): (Vec<_>, Vec<_>) = projects.iter().partition(|p| !p.hidden);
    for p in shown.into_iter().chain(hidden) {
        let folder = visible_name(&short_path(&p.folder, home, windows));
        // One on a server says on which.
        let on = p.server().and_then(|at| ssh_profiles.iter().find(|s| s.id == at.profile));
        let folder = on.map_or(folder.clone(), |s| format!("{} \u{b7} {folder}", s.name));
        // A hidden one (#1228) is listed too: opening by name is how it stays within reach.
        let detail = if p.hidden { format!("Hidden \u{b7} {folder}") } else { folder };
        let target = Target::Project { id: p.id.clone() };
        out.push(entry(format!("ws:{}", p.id), visible_name(&p.name), detail, target));
    }
    for p in projects {
        // The one the project stands on, where it is a tab the user calls otherwise.
        let own = |s: &&Saved| s.id != p.id || (!s.bare && s.name != p.name);
        let saved = p.checkouts.iter().flat_map(|c| &c.saved).filter(own);
        for s in saved {
            let detail = format!("Saved tab \u{b7} {}", visible_name(&p.name));
            let target = Target::SavedTab { id: s.id.clone() };
            // The project has the other key of the one it stands on.
            let kind = if s.id == p.id { "tab" } else { "ws" };
            out.push(entry(format!("{kind}:{}", s.id), visible_name(&s.name), detail, target));
        }
    }
    for (at, p) in projects.iter().enumerate() {
        for (c, checkout) in p.checkouts.iter().enumerate().skip(1).filter(|(_, c)| !c.gone) {
            let Some(place) = place_at(projects, (at, c), windows) else { continue };
            let name = checkout_name(checkout, false).unwrap_or_default();
            // Under a name of its own, its branch still finds it.
            let branch = branch_name(checkout).filter(|branch| *branch != name);
            let detail = [Some(p.name.clone()), branch].into_iter().flatten();
            let detail: Vec<String> = detail.map(|part| visible_name(&part)).collect();
            let key = format!("wt:{}", checkout.folder);
            let target = Target::Checkout { project: place.project, folder: place.folder };
            out.push(entry(key, visible_name(&name), detail.join(" \u{b7} "), target));
        }
    }
}

/// Every entry the picker can show, by kind in a fixed order: favorites, the recents that are no
/// favorite, projects with their saved tabs and worktrees, SSH profiles (with the groups they are
/// in), config aliases, actions, panes. A folder that is a project or a worktree is listed as that
/// alone. Ordering for display is [`rows`]' job.
pub fn build_entries(src: &Sources) -> Vec<Entry> {
    let mut out = Vec::new();
    let short = |path: &str| short_path(path, src.home, src.windows);
    let of_projects = src.projects.iter().flat_map(|p| &p.checkouts).map(|c| c.folder.as_str());
    let mut folders: HashSet<String> = of_projects
        .filter(|folder| !same_path(folder, src.home, src.windows))
        .map(|folder| path_key(folder, src.windows))
        .collect();
    for f in src.favorites {
        if !folders.insert(path_key(&f.path, src.windows)) {
            continue;
        }
        // Favorites saved by an old Windows-only split stored the whole path as the label.
        let label = if f.label == f.path { label_from_cwd(&f.path) } else { f.label.clone() };
        let target = Target::Folder { path: f.path.clone(), fav: true };
        out.push(entry(format!("folder:{}", f.path), label, short(&f.path), target));
    }
    for p in src.recents {
        if !folders.insert(path_key(p, src.windows)) {
            continue;
        }
        let target = Target::Folder { path: p.clone(), fav: false };
        out.push(entry(format!("folder:{p}"), label_from_cwd(p), short(p), target));
    }
    project_entries(src, &mut out);
    let mut profiles = HashSet::new();
    for p in src.ssh_profiles {
        if !profiles.insert(p.id.as_str()) {
            continue;
        }
        let groups: Vec<&str> = src
            .ssh_groups
            .iter()
            .filter(|g| g.member_ids.contains(&p.id))
            .map(|g| g.name.as_str())
            .collect();
        let dest = p.dest.text();
        let mut detail = dest.clone();
        if !groups.is_empty() {
            detail = format!("{detail} · {}", groups.join(", "));
        }
        let reference = SshRef::Profile { id: p.id.clone() };
        let key = ssh_key(&reference);
        out.push(entry(key, p.name.clone(), detail, Target::Ssh { reference, dest }));
    }
    let mut hosts = HashSet::new();
    for host in src.config_hosts {
        if !hosts.insert(host.as_str()) {
            continue;
        }
        let reference = SshRef::ConfigHost { host: host.clone() };
        let key = ssh_key(&reference);
        let target = Target::Ssh { reference, dest: host.clone() };
        out.push(entry(key, host.clone(), "~/.ssh/config".into(), target));
    }
    for (id, name) in src.agents {
        let target = Target::NewAgent { id: (*id).to_owned() };
        let label = format!("New agent: {name}");
        out.push(entry(format!("new-agent:{id}"), label, String::new(), target));
    }
    for a in src.actions {
        let target = Target::Action { id: a.id, keywords: a.keywords };
        out.push(entry(format!("action:{}", a.id), a.name.into(), String::new(), target));
    }
    for p in src.panes {
        // What its name does not say yet.
        let named = p.name.to_lowercase();
        let agent = Some(&p.agent).filter(|agent| !named.contains(&agent.to_lowercase()));
        let tab = Some(&p.tab).filter(|tab| **tab != p.name && !p.place.contains(tab.as_str()));
        let parts = [agent, Some(&p.place), tab].into_iter().flatten();
        let parts: Vec<&str> = parts.map(String::as_str).filter(|part| !part.is_empty()).collect();
        let detail = parts.join(" \u{b7} ");
        let target = Target::Pane {
            id: p.id,
            needs_you: p.needs_you,
            agent: p.agent.clone(),
            beside: format!("{} {}", p.state, p.tab),
        };
        out.push(entry(format!("pane:{}", p.id), p.name.clone(), detail, target));
    }
    out
}

/// What else finds an agent's "New agent: …".
const AGENT_KEYWORDS: &str = "start run chat";

/// The ad-hoc entry for the text after `@`, or `None` when that text is no destination main
/// would connect to (whitespace, a control character, a flag-looking host or user, a bad port,
/// a host over 255): an entry that can only end in an error is a broken button.
pub fn adhoc_entry(text: &str) -> Option<Entry> {
    let d = parse_destination(text).filter(adhoc_allowed)?;
    let dest = d.text();
    let reference = SshRef::Adhoc(d);
    let key = ssh_key(&reference);
    let target = Target::Ssh { reference, dest: dest.clone() };
    Some(entry(key, format!("Connect to {dest}"), String::new(), target))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Action,
    Ssh,
    File,
}

/// `>` narrows to actions, `@` to SSH targets, `/` to files; only at the very start, so `root@host`
/// typed as a plain search stays one.
pub fn parse_query(raw: &str) -> (Scope, &str) {
    // JavaScript's trim: a pasted BOM goes, U+0085 stays.
    let q = raw.trim_start_matches(js_space);
    if let Some(rest) = q.strip_prefix('>') {
        return (Scope::Action, rest.trim_matches(js_space));
    }
    if let Some(rest) = q.strip_prefix('@') {
        return (Scope::Ssh, rest.trim_matches(js_space));
    }
    if let Some(rest) = q.strip_prefix('/') {
        return (Scope::File, rest.trim_matches(js_space));
    }
    (Scope::All, q.trim_matches(js_space))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Heading(&'static str),
    Entry(Entry),
    /// What is offered under all of them, apart: to add what is not there yet.
    Last(Entry),
}

impl Row {
    /// What Enter opens; none for a heading.
    pub fn entry(&self) -> Option<&Entry> {
        match self {
            Row::Heading(_) => None,
            Row::Entry(entry) | Row::Last(entry) => Some(entry),
        }
    }
}

fn section(title: &'static str, entries: Vec<Entry>) -> Vec<Row> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![Row::Heading(title)];
    rows.extend(entries.into_iter().map(Row::Entry));
    rows
}

/// Stable reorder: the keys in `mru` first, in its order; everything else after, in its own.
fn by_recency(mut entries: Vec<Entry>, mru: &[String]) -> Vec<Entry> {
    // A key listed twice ranks by its last place, as a JavaScript Map built from the list does.
    let rank = |e: &Entry| mru.iter().rposition(|k| *k == e.key).unwrap_or(usize::MAX);
    entries.sort_by_key(rank);
    entries
}

/// The rows to show for a query.
/// - Empty: the panes blocked on the user, recently used (up to [`RECENT_MAX`]), then favorites,
///   projects, saved tabs, servers, folders and the other panes. No actions: twenty commands would
///   bury what a user opens; they are one `>` away. No worktrees but those used recently: agents
///   leave dozens.
/// - A prefix alone (`>` or `@`): that one section, recently used first. Of files (`/`) those opened
///   lately, then others.
/// - Text: what answers it, over every kind in scope, the best first ([`Fit`]); what has but its
///   letters only where nothing does better. Hits stand under their kind's heading, the section
///   with the best hit first and best first inside each.
///
/// Under an empty query and an `@` one stands what begins something new ([`Row::Last`]). No
/// entry is listed twice, and no heading stands without an entry under it.
pub fn rows(entries: &[Entry], raw_query: &str, mru: &[String]) -> Vec<Row> {
    let (scope, text) = parse_query(raw_query);
    // A whole path that was pasted may be a folder's.
    let path = (scope == Scope::File).then_some(raw_query.trim_matches(js_space));
    let is_file = |e: &Entry| matches!(e.target, Target::File { .. });
    let path = path.filter(|path| {
        !text.is_empty() && (path.matches('/').count() > 1 || !entries.iter().any(is_file))
    });
    let is_there = |e: &Entry| {
        let folder = matches!(e.kind(), Kind::Folder | Kind::Project | Kind::Checkout);
        folder && path.is_some_and(|path| e.fit(path).is_some_and(|fit| fit != Fit::Loose))
    };
    let in_scope: Vec<&Entry> = entries
        .iter()
        .filter(|e| match scope {
            Scope::All => true,
            Scope::Action => e.kind() == Kind::Action,
            Scope::Ssh => e.kind() == Kind::Server,
            Scope::File => is_file(e) || is_there(e),
        })
        .collect();
    let text = path.filter(|_| in_scope.iter().any(|e| !is_file(e))).unwrap_or(text);
    let last: &[&str] = match scope {
        Scope::All if text.is_empty() => &["just-start", "add-project"],
        Scope::Ssh => &["add-server"],
        _ => &[],
    };
    let action = |last: &&str| {
        let is = |e: &&Entry| matches!(e.target, Target::Action { id, .. } if id == *last);
        entries.iter().find(is).cloned().map(Row::Last)
    };
    let last = last.iter().filter_map(action);

    if text.is_empty() {
        let of = |kind: Kind| -> Vec<Entry> {
            in_scope.iter().filter(|e| e.kind() == kind).map(|e| (*e).clone()).collect()
        };
        let all_of = |kind: Kind| section(kind.title(), by_recency(of(kind), mru));
        let mut out = match scope {
            Scope::Action => all_of(Kind::Action),
            Scope::Ssh => all_of(Kind::Server),
            Scope::File => {
                let (lately, others) =
                    of(Kind::File).into_iter().partition(|e| mru.contains(&e.key));
                let mut out = section("Recent", by_recency(lately, mru));
                out.extend(section(Kind::File.title(), others));
                out
            }
            Scope::All => Vec::new(),
        };
        if scope != Scope::All {
            out.extend(last);
            return out;
        }
        let blocked: Vec<Entry> =
            in_scope.iter().filter(|e| e.needs_you()).map(|e| (*e).clone()).collect();
        let mut recent: Vec<Entry> = Vec::new();
        for k in mru {
            if let Some(e) = in_scope.iter().find(|e| e.key == *k)
                && !recent.iter().any(|r| r.key == e.key)
            {
                recent.push((*e).clone());
            }
            if recent.len() >= RECENT_MAX {
                break;
            }
        }
        let is_fav = |e: &Entry| matches!(e.target, Target::Folder { fav: true, .. });
        let is_new = |e: &Entry| !e.needs_you() && !recent.iter().any(|r| r.key == e.key);
        let rest = |kind: Kind| -> Vec<Entry> {
            of(kind).into_iter().filter(|e| is_new(e) && !is_fav(e)).collect()
        };
        let favs = of(Kind::Folder).into_iter().filter(|e| is_new(e) && is_fav(e)).collect();
        out.extend(section(NEEDS_YOU, blocked));
        out.extend(section("Recent", recent.clone()));
        out.extend(section("Favorites", favs));
        for kind in [Kind::Project, Kind::Saved, Kind::Server, Kind::Folder] {
            out.extend(section(kind.title(), rest(kind)));
        }
        for kind in [Kind::Pane, Kind::WebPage, Kind::Document] {
            out.extend(section(kind.title(), rest(kind)));
        }
        out.extend(last);
        return out;
    }

    let mut hits: Vec<(Fit, &Entry)> =
        in_scope.iter().filter_map(|e| Some((e.fit(text)?, *e))).collect();
    let clear = hits.iter().any(|(fit, _)| *fit != Fit::Loose);
    if clear {
        hits.retain(|(fit, _)| *fit != Fit::Loose);
    }
    // A setting that is but an action's name says no more than the action.
    let actions: Vec<String> = hits
        .iter()
        .filter(|(_, e)| e.kind() == Kind::Action)
        .map(|(_, e)| e.label.to_lowercase())
        .collect();
    hits.retain(|(_, e)| e.kind() != Kind::Setting || !actions.contains(&e.label.to_lowercase()));
    hits.sort_by_cached_key(|(fit, e)| {
        let at = |text_of: String| words_at(&units(&text_of), text);
        // These come in the order they were found in.
        let found = matches!(e.kind(), Kind::File | Kind::Talk);
        let tight = found.then_some(0).or_else(|| at(e.label.clone()));
        let tight = tight.or_else(|| at(e.search_key())).unwrap_or(i64::MIN);
        (*fit, e.kind(), !e.needs_you(), std::cmp::Reverse(tight))
    });
    let mut pages = 0;
    hits.retain(|(_, e)| {
        pages += usize::from(e.kind() == Kind::Page);
        e.kind() != Kind::Page || pages <= PAGES_MAX
    });
    let mut hits: Vec<Entry> = hits.into_iter().map(|(_, e)| e.clone()).collect();
    if scope == Scope::Ssh {
        with_adhoc(&mut hits, clear, text, entries);
    }
    let mut order: Vec<Kind> = Vec::new();
    for h in &hits {
        if !order.contains(&h.kind()) {
            order.push(h.kind());
        }
    }
    let of = |kind: Kind| hits.iter().filter(|h| h.kind() == kind).cloned().collect();
    order.iter().flat_map(|&kind| section(kind.title(), of(kind))).chain(last).collect()
}

/// Adds the ad-hoc entry to an `@` query's hits. It leads the SSH section when the text can
/// only be a destination (it names a user or a port) or nothing else matched it (`clear`). A bare
/// word that
/// also matches something puts it last, so "type part of the name, press Enter" keeps opening the
/// saved profile with its key and password. Not offered at all for a bare word that is a config
/// alias, nor for the exact destination of a saved profile (Backspace on that profile's row
/// produces that text, and Enter must then still open the profile).
fn with_adhoc(hits: &mut Vec<Entry>, clear: bool, text: &str, entries: &[Entry]) {
    let Some(adhoc) = adhoc_entry(text) else { return };
    let Target::Ssh { reference: SshRef::Adhoc(d), dest } = &adhoc.target else { return };
    let profile_dests: Vec<&str> = entries
        .iter()
        .filter_map(|e| match &e.target {
            Target::Ssh { reference: SshRef::Profile { .. }, dest } => Some(dest.as_str()),
            _ => None,
        })
        .collect();
    if profile_dests.contains(&dest.as_str()) {
        return;
    }
    let explicit = d.user.is_some() || d.port.is_some();
    let is_alias = |e: &Entry| match &e.target {
        Target::Ssh { reference: SshRef::ConfigHost { host }, .. } => *host == d.host,
        _ => false,
    };
    if !explicit && entries.iter().any(is_alias) {
        return;
    }
    // The same host (and port) as a profile but no user is another connection (ssh then takes
    // the local user name): offered, but after the profile.
    let host_part = |p: &str| p[p.rfind('@').map_or(0, |i| i + 1)..].to_string();
    let same_host = d.user.is_none() && profile_dests.iter().any(|&p| host_part(p) == *dest);
    if (explicit && !same_host) || !clear {
        hits.insert(0, adhoc);
    } else {
        hits.push(adhoc);
    }
}

/// Backspace in the field: once the arrow keys moved the selection onto an SSH
/// row, its free-input form (`@user@host:port`, `@alias`) replaces the filter, so a saved target
/// can be edited into a one-off connection. `None` is an ordinary Backspace: after typing, with
/// the caret not at the end, on a row that is not SSH, or when the field holds that form already.
pub fn ssh_backspace_fill(
    entry: Option<&Entry>,
    navigated: bool,
    caret_at_end: bool,
    value: &str,
) -> Option<String> {
    let Target::Ssh { dest, .. } = &entry?.target else { return None };
    let fill = format!("@{dest}");
    (navigated && caret_at_end && fill != value).then_some(fill)
}

/// Where the selection starts: the first entry, so Ctrl+K and Enter goes to the first agent that
/// waits. Nowhere where that has but the letters of what was typed: Enter then does nothing, above
/// all it connects to no server. With nothing found at all it is on what looks for it in the files.
pub fn start_selection(rows: &[Row], raw_query: &str) -> Option<usize> {
    let text = parse_query(raw_query).1;
    if text.is_empty() {
        return rows.iter().position(|row| row.entry().is_some());
    }
    let found = rows.iter().position(|row| matches!(row, Row::Entry(_)));
    let Some(first) = found else {
        let looks = |entry: &Entry| matches!(entry.target, Target::InFiles | Target::InTalks);
        return rows.iter().position(|row| row.entry().is_some_and(looks));
    };
    let fit = rows[first].entry().and_then(|entry| entry.fit(text));
    fit.filter(|fit| *fit != Fit::Loose).map(|_| first)
}

/// Moves the selection `delta` entries (±1 for the arrows, ±a page), stepping over headings and
/// clamping at both ends: never wrapping, never landing on a heading. From nowhere it goes to the
/// first.
pub fn move_selection(rows: &[Row], selected: Option<usize>, delta: isize) -> Option<usize> {
    let entries: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].entry().is_some()).collect();
    let last = entries.len().checked_sub(1)?;
    let Some(at) = entries.iter().position(|&i| Some(i) == selected) else {
        return Some(entries[0]);
    };
    Some(entries[at.saturating_add_signed(delta).min(last)])
}

/// `key` at the front of the recent-use list, once, capped at [`MRU_MAX`].
pub fn push_mru(mru: &[String], key: &str) -> Vec<String> {
    let rest = mru.iter().filter(|k| *k != key).cloned();
    std::iter::once(key.to_string()).chain(rest).take(MRU_MAX).collect()
}

/// The items whose key answers the query (ignoring case), best first: the tighter and the earlier the
/// match, the better. Those whose key holds every word of it as it was typed, else those that hold
/// at least its letters in their order. An empty query keeps everything in its order.
pub fn fuzzy_filter<T>(items: Vec<T>, query: &str, key: impl Fn(&T) -> String) -> Vec<T> {
    let q = query.trim_matches(js_space);
    if q.is_empty() {
        return items;
    }
    let mut scored: Vec<(bool, i64, T)> = items
        .into_iter()
        .filter_map(|item| {
            let key = units(&key(&item));
            let plain = words_at(&key, q);
            Some((plain.is_some(), plain.or_else(|| letters_at(&key, q))?, item))
        })
        .collect();
    if scored.iter().any(|(plain, ..)| *plain) {
        scored.retain(|(plain, ..)| *plain);
    }
    // Stable, as JavaScript's sort: equal scores keep their order.
    scored.sort_by_key(|&(_, score, _)| std::cmp::Reverse(score));
    scored.into_iter().map(|(.., item)| item).collect()
}

/// In small letters and in UTF-16 units, as JavaScript counts positions.
fn units(text: &str) -> Vec<u16> {
    text.to_lowercase().encode_utf16().collect()
}

/// A match from unit `first` to before `end`. It can go below zero for a long key and still be one.
fn score(first: usize, end: usize) -> i64 {
    1000 - (end - first) as i64 * 2 - first as i64
}

/// `None` when a word of `query` is not in `key`.
fn words_at(key: &[u16], query: &str) -> Option<i64> {
    let (mut first, mut end) = (usize::MAX, 0);
    for word in query.split_whitespace().map(units) {
        let at = key.windows(word.len()).position(|part| part == word)?;
        (first, end) = (first.min(at), end.max(at + word.len()));
    }
    (first < end).then(|| score(first, end))
}

/// `None` when `key` does not hold the letters of `query` in their order.
fn letters_at(key: &[u16], query: &str) -> Option<i64> {
    let mut from = 0;
    let mut first = None;
    for unit in units(query) {
        let found = from + key[from..].iter().position(|&u| u == unit)?;
        first.get_or_insert(found);
        from = found + 1;
    }
    Some(score(first.unwrap_or(0), from))
}

/// A feature behind a flag: flagged off, its action is not offered at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Sftp,
    BrowserPane,
    PortForwards,
    Library,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Needs {
    Nothing,
    /// A tab to act on.
    Tab,
    /// A split the active pane sits in.
    Flip,
    /// Other tabs beside the one in front.
    OtherTabs,
    /// Tabs there whose agents are done.
    FinishedTabs,
    /// A closed tab to reopen.
    ClosedTab,
    /// A chosen project the sidebar shows.
    Project,
    /// A chosen project that is a repository git may be asked in.
    Repo,
    /// The worktree the user is in, not its project's own folder.
    Worktree,
    /// An active pane whose terminal ended.
    Ended,
    /// An active pane whose server is gone.
    Lost,
    /// An active pane whose screen can be cleared.
    Clears,
    /// An active pane that is a terminal.
    Terminal,
    /// A tab of no project, on a folder that can be one.
    Loose,
    /// Agents that rest since a restart.
    Resting,
    /// An active pane with an agent another one can take over from.
    Agent,
    /// An active pane whose agent has several accounts here.
    Accounts,
}

/// An action a user can run by name. The ids are those of the keybinding registry where both
/// name the same action.
#[derive(Debug, PartialEq, Eq)]
pub struct ActionDef {
    pub id: &'static str,
    /// The wording of the menu item or button it mirrors.
    pub name: &'static str,
    /// More words the search finds it by ("tidy" finds Even out panes).
    pub keywords: &'static str,
    needs: Needs,
    flag: Option<Flag>,
}

const fn act(
    id: &'static str,
    name: &'static str,
    keywords: &'static str,
    needs: Needs,
    flag: Option<Flag>,
) -> ActionDef {
    ActionDef { id, name, keywords, needs, flag }
}

/// In the order `>` lists them before anything is typed: the everyday ones first.
pub static ACTIONS: [ActionDef; 87] = [
    act("restart", "Restart", "start try again retry terminal", Needs::Ended, None),
    act("reconnect", "Reconnect", "try again retry server ssh", Needs::Lost, None),
    act("go-on", "Waiting agents go on", "restart continue resume all", Needs::Resting, None),
    act(
        "just-start",
        "Just start",
        "new agent draft folder without project try scratch",
        Needs::Nothing,
        None,
    ),
    act(
        "just-start-terminal",
        "Just start a terminal",
        "new shell draft folder without project try scratch",
        Needs::Nothing,
        None,
    ),
    act("make-project", "Make it a project\u{2026}", "add draft folder keep", Needs::Loose, None),
    act("new-tab", "New tab", "terminal", Needs::Nothing, None),
    act("new-worktree", "New worktree\u{2026}", "branch git checkout", Needs::Repo, None),
    act("add-project", "Add project\u{2026}", "open folder workspace", Needs::Nothing, None),
    act(
        "add-server-project",
        "Add project on a server\u{2026}",
        "ssh host remote folder connect",
        Needs::Nothing,
        None,
    ),
    act(
        "clone-repository",
        "Clone a repository\u{2026}",
        "git github download project",
        Needs::Nothing,
        None,
    ),
    act("connect-server", "Connect to a server\u{2026}", "ssh host remote", Needs::Nothing, None),
    act("add-server", "Add server\u{2026}", "ssh host profile remote new", Needs::Nothing, None),
    act("new-saved-tab", "New saved tab\u{2026}", "workspace layout grid", Needs::Nothing, None),
    act("close-tab", "Close tab", "", Needs::Tab, None),
    act("close-others", "Close other tabs", "all but this one", Needs::OtherTabs, None),
    act("close-finished", "Close finished tabs", "done agents tidy", Needs::FinishedTabs, None),
    act("reopen-tab", "Reopen closed tab", "", Needs::ClosedTab, None),
    act("rename-tab", "Rename tab\u{2026}", "name title", Needs::Tab, None),
    act("rename-pane", "Rename pane\u{2026}", "name title", Needs::Tab, None),
    act("split-row", "Split right", "side by side vertical", Needs::Tab, None),
    act("split-col", "Split down", "top/bottom horizontal", Needs::Tab, None),
    act("close-pane", "Close pane", "", Needs::Tab, None),
    act("maximize", "Maximize pane", "zoom restore", Needs::Tab, None),
    act("even", "Even out panes", "tidy panes equal sizes", Needs::Tab, None),
    act("flip-split", "Flip split", "rotate axis", Needs::Flip, None),
    act(
        "browser-pane",
        "Browser pane",
        "web page preview localhost youtube shorts tiktok instagram reels",
        Needs::Tab,
        Some(Flag::BrowserPane),
    ),
    act("find", "Find", "search in terminal", Needs::Tab, None),
    act("clear-terminal", "Clear terminal", "empty screen cls", Needs::Clears, None),
    act("select-terminal", "Select all text", "terminal mark copy", Needs::Terminal, None),
    act("sidebar", "Show or hide the sidebar", "toggle", Needs::Nothing, None),
    act(
        "side-panel",
        "Show or hide the right sidebar",
        "toggle side panel git files memory",
        Needs::Nothing,
        None,
    ),
    act("git", "Git panel", "changes stage branch side panel", Needs::Nothing, None),
    act("commit", "Commit", "git message changes", Needs::Nothing, None),
    act("git-pull", "Pull", "git remote", Needs::Nothing, None),
    act("git-push", "Push", "git remote publish branch", Needs::Nothing, None),
    act("git-fetch", "Fetch", "git remote", Needs::Nothing, None),
    act("git-history", "History", "git log commits graph", Needs::Nothing, None),
    act("git-pull-request", "Pull request", "github checks merge review", Needs::Nothing, None),
    act(
        "git-all-of-branch",
        "All of this branch",
        "git diff review changes against main",
        Needs::Nothing,
        None,
    ),
    act("git-switch", "Switch branch\u{2026}", "git checkout new branch", Needs::Nothing, None),
    act("memory", "Memory panel", "claude notes side panel", Needs::Nothing, None),
    act("project-note", "Project note", "about describe agents memory", Needs::Project, None),
    act("files", "Files panel", "editor side panel", Needs::Nothing, None),
    act(
        "find-in-files",
        "Search in files\u{2026}",
        "find text grep contents",
        Needs::Nothing,
        None,
    ),
    act("library", "Library", "installed mcp", Needs::Nothing, Some(Flag::Library)),
    act(
        "library-servers",
        "Library: MCP servers",
        "install tools",
        Needs::Nothing,
        Some(Flag::Library),
    ),
    act("library-skills", "Library: Skills", "install", Needs::Nothing, Some(Flag::Library)),
    act("library-plugins", "Library: Plugins", "install", Needs::Nothing, Some(Flag::Library)),
    act(
        "library-import",
        "Import MCP servers\u{2026}",
        "library claude desktop cursor codex",
        Needs::Nothing,
        Some(Flag::Library),
    ),
    act("settings", "Settings", "preferences options", Needs::Nothing, None),
    act("home", "Home", "start screen projects", Needs::Nothing, None),
    act("first-steps", "First steps", "tutorial introduction welcome", Needs::Nothing, None),
    act("tour", "Tour of the window", "tutorial introduction", Needs::Nothing, None),
    act("messages", "Messages", "bell notices notifications", Needs::Nothing, None),
    act("plans", "Plans", "limits accounts usage left claude codex", Needs::Nothing, None),
    act(
        "earlier",
        "Earlier conversations\u{2026}",
        "chats history past resume old sessions search claude codex",
        Needs::Nothing,
        None,
    ),
    act(
        "pages",
        "Pages\u{2026}",
        "made by agents chat answers artifacts mockups reports charts html all kept",
        Needs::Nothing,
        None,
    ),
    act("rename-project", "Rename project\u{2026}", "name sidebar", Needs::Project, None),
    act("hide-project", "Hide project", "sidebar", Needs::Project, None),
    act(
        "remove-worktree",
        "Remove worktree\u{2026}",
        "delete branch git checkout",
        Needs::Worktree,
        None,
    ),
    act(
        "worktree-setup",
        "Worktree setup\u{2026}",
        "copy files env run once install command",
        Needs::Repo,
        None,
    ),
    act(
        "update-worktrees",
        "Update worktrees",
        "main merge pull follow behind branches bring along latest",
        Needs::Repo,
        None,
    ),
    act(
        "clean-up-worktrees",
        "Clean up worktrees\u{2026}",
        "remove delete merged free disk space room size build output target node_modules",
        Needs::Repo,
        None,
    ),
    act(
        "sftp",
        crate::sftp::OPEN,
        "transfer upload download ssh files browser",
        Needs::Nothing,
        Some(Flag::Sftp),
    ),
    act(
        "port-forwards",
        "Port forwards",
        "tunnel ssh forwarding socks",
        Needs::Nothing,
        Some(Flag::PortForwards),
    ),
    act("next-waiting", "Next waiting agent", "needs you question", Needs::Nothing, None),
    act("overview", "Overview", "all panes wall zoom out every agent small", Needs::Tab, None),
    act("prompts", "Prompts", "saved text library", Needs::Tab, None),
    act(
        "continue-with",
        "Continue with\u{2026}",
        "another agent hand over off summary claude codex",
        Needs::Agent,
        None,
    ),
    act("switch-account", "Switch account\u{2026}", "login limit plan", Needs::Accounts, None),
    act("next-session", "Next tab", "switch", Needs::Tab, None),
    act("prev-session", "Previous tab", "switch", Needs::Tab, None),
    act("next-worktree", "Next worktree", "switch branch", Needs::Project, None),
    act("prev-worktree", "Previous worktree", "switch branch", Needs::Project, None),
    act("next-pane", "Next pane", "switch", Needs::Tab, None),
    act("prev-pane", "Previous pane", "switch", Needs::Tab, None),
    act("project-list", "Go to projects", "sidebar keyboard", Needs::Nothing, None),
    act("panel-keys", "Go to the right sidebar", "panel keyboard", Needs::Nothing, None),
    act("focus-left", "Focus left", "pane", Needs::Flip, None),
    act("focus-right", "Focus right", "pane", Needs::Flip, None),
    act("focus-up", "Focus up", "pane", Needs::Flip, None),
    act("focus-down", "Focus down", "pane", Needs::Flip, None),
    act("swap-left", "Swap left", "pane move", Needs::Flip, None),
    act("swap-right", "Swap right", "pane move", Needs::Flip, None),
    act("swap-up", "Swap up", "pane move", Needs::Flip, None),
    act("swap-down", "Swap down", "pane move", Needs::Flip, None),
];

/// What decides which actions are worth offering.
pub struct ActionState {
    /// The flags that are on.
    pub flags: Vec<Flag>,
    /// An active tab for tab and pane actions to act on.
    pub has_tab: bool,
    /// The active pane sits in a split that can be flipped.
    pub can_flip: bool,
    /// Other tabs beside the one in front.
    pub other_tabs: bool,
    /// Tabs there whose agents are done.
    pub finished_tabs: bool,
    /// A closed tab to reopen.
    pub has_closed_tab: bool,
    /// The user is in a project the sidebar shows.
    pub has_project: bool,
    /// The user is in a project that is a repository git may be asked in.
    pub has_repo: bool,
    /// The user is in a worktree beside its project's own folder.
    pub has_worktree: bool,
    /// The active pane's terminal ended, and can start again.
    pub restarts: bool,
    /// The active pane's connection ended, and can be made again.
    pub reconnects: bool,
    /// The active pane's screen can be cleared: a shell waits there.
    pub clears: bool,
    /// The active pane is a terminal.
    pub terminal: bool,
    /// The user is in a tab of no project whose folder can be one.
    pub makes_project: bool,
    /// Agents rest since a restart until the user lets them go on.
    pub agents_rest: bool,
    /// Another agent can go on where the active pane's is.
    pub continues: bool,
    /// The active pane's agent has several accounts.
    pub accounts: bool,
}

/// The actions worth offering now, in [`ACTIONS`] order. A flagged-off feature is absent: the
/// picker must not become a way into something a build hides.
pub fn available_actions(s: &ActionState) -> Vec<&'static ActionDef> {
    let allowed = |a: &ActionDef| match a.needs {
        Needs::Nothing => true,
        Needs::Tab => s.has_tab,
        Needs::Flip => s.has_tab && s.can_flip,
        Needs::OtherTabs => s.other_tabs,
        Needs::FinishedTabs => s.finished_tabs,
        Needs::ClosedTab => s.has_closed_tab,
        Needs::Project => s.has_project,
        Needs::Repo => s.has_repo,
        Needs::Worktree => s.has_worktree,
        Needs::Ended => s.restarts,
        Needs::Lost => s.reconnects,
        Needs::Clears => s.clears,
        Needs::Terminal => s.terminal,
        Needs::Loose => s.makes_project,
        Needs::Resting => s.agents_rest,
        Needs::Agent => s.continues,
        Needs::Accounts => s.accounts,
    };
    let flag_on = |a: &ActionDef| a.flag.is_none_or(|f| s.flags.contains(&f));
    ACTIONS.iter().filter(|a| flag_on(a) && allowed(a)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{Checkout, GitState};

    fn saved(id: &str, name: &str) -> Saved {
        Saved { id: id.into(), name: name.into(), panes: 1, bare: false }
    }

    fn project(id: &str, name: &str, folder: &str) -> Project {
        let own = Checkout {
            folder: folder.into(),
            branch: Some("main".into()),
            saved: vec![saved(id, name)],
            ..Checkout::default()
        };
        Project {
            id: id.into(),
            name: name.into(),
            folder: folder.into(),
            hidden: false,
            git: GitState::Repo,
            checkouts: vec![own],
            entries: vec![id.into()],
        }
    }

    fn worktree(folder: &str, branch: &str) -> Checkout {
        Checkout { folder: folder.into(), branch: Some(branch.into()), ..Checkout::default() }
    }

    fn profile(
        id: &str,
        name: &str,
        host: &str,
        user: Option<&str>,
        port: Option<u16>,
    ) -> SshProfile {
        let dest = Destination { host: host.into(), user: user.map(Into::into), port };
        SshProfile { id: id.into(), name: name.into(), dest }
    }

    struct Fixture {
        favorites: Vec<Favorite>,
        recents: Vec<String>,
        projects: Vec<Project>,
        agents: Vec<(&'static str, &'static str)>,
        profiles: Vec<SshProfile>,
        groups: Vec<SshGroup>,
        hosts: Vec<String>,
        panes: Vec<OpenPane>,
    }

    fn fixture() -> Fixture {
        let favorite = Favorite { label: "trunkr".into(), path: "/code/trunkr".into() };
        Fixture {
            favorites: vec![favorite],
            recents: ["/code/lib", "/code/trunkr", "/tmp/scratch"].map(String::from).to_vec(),
            projects: vec![
                project("w2", "Website", "/code/site"),
                project("w1", "Backend", "/code/api"),
            ],
            agents: Vec::new(),
            profiles: vec![
                profile("p1", "core-sw01", "core-sw01.lan", Some("root"), Some(2222)),
                profile("p2", "edge-fw", "edge.lan", None, None),
            ],
            groups: vec![SshGroup { name: "Datacenter".into(), member_ids: vec!["p1".into()] }],
            hosts: vec!["bastion".into()],
            panes: Vec::new(),
        }
    }

    fn pane(id: PaneId, name: &str, state: &'static str) -> OpenPane {
        let (name, tab, place) = (name.into(), "Tests".into(), "Backend · fix/api".into());
        let agent = "Codex".into();
        OpenPane { id, name, agent, tab, place, state, needs_you: state == NEEDS_YOU }
    }

    impl Fixture {
        fn entries(&self) -> Vec<Entry> {
            let actions: Vec<&'static ActionDef> = ACTIONS.iter().collect();
            build_entries(&Sources {
                favorites: &self.favorites,
                recents: &self.recents,
                projects: &self.projects,
                home: "/home/u",
                windows: false,
                ssh_profiles: &self.profiles,
                ssh_groups: &self.groups,
                config_hosts: &self.hosts,
                agents: &self.agents,
                actions: &actions,
                panes: &self.panes,
            })
        }
    }

    fn kind(e: &Entry) -> &'static str {
        match e.target {
            Target::Folder { .. } => "folder",
            Target::Project { .. } => "project",
            Target::SavedTab { .. } => "saved",
            Target::Checkout { .. } => "worktree",
            Target::Ssh { .. } => "ssh",
            Target::Action { .. } | Target::NewAgent { .. } => "action",
            Target::Setting { .. } => "setting",
            Target::Page { .. } => "page",
            Target::Pane { .. } => "pane",
            _ => "found",
        }
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        let line = |r: &Row| match r {
            Row::Heading(title) => format!("# {title}"),
            Row::Entry(e) => format!("{}:{}", kind(e), e.label),
            Row::Last(e) => format!("+ {}", e.label),
        };
        rows.iter().map(line).collect()
    }

    fn entries_of(rows: &[Row]) -> Vec<Entry> {
        let entry = |r: &Row| match r {
            Row::Entry(e) => Some(e.clone()),
            _ => None,
        };
        rows.iter().filter_map(entry).collect()
    }

    fn mru(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    fn labelled<'a>(entries: &'a [Entry], label: &str) -> &'a Entry {
        entries.iter().find(|e| e.label == label).unwrap()
    }

    fn adhoc_ref(rows: &[Row]) -> Option<Destination> {
        entries_of(rows).into_iter().find_map(|e| match e.target {
            Target::Ssh { reference: SshRef::Adhoc(d), .. } => Some(d),
            _ => None,
        })
    }

    #[test]
    fn builds_every_kind_with_unique_keys() {
        let all = fixture().entries();
        let kinds: HashSet<&str> = all.iter().map(kind).collect();
        assert_eq!(kinds, HashSet::from(["action", "folder", "project", "ssh"]));
        let ssh: Vec<&str> = all.iter().filter(|e| kind(e) == "ssh").map(|e| &*e.label).collect();
        assert_eq!(ssh, ["core-sw01", "edge-fw", "bastion"]);
        let keys: HashSet<&str> = all.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys.len(), all.len());
    }

    #[test]
    fn a_folder_both_favorite_and_recent_is_listed_once_as_the_favorite() {
        let folders: Vec<(String, bool)> = fixture()
            .entries()
            .into_iter()
            .filter_map(|e| match e.target {
                Target::Folder { path, fav } => Some((path, fav)),
                _ => None,
            })
            .collect();
        let want = [("/code/trunkr", true), ("/code/lib", false), ("/tmp/scratch", false)];
        assert_eq!(folders, want.map(|(p, f)| (p.to_string(), f)));
    }

    /// A folder that is a project or a worktree is that, not a folder too; the home folder stays
    /// one, whatever entries sit there.
    #[test]
    fn the_folder_of_a_project_is_not_listed_twice() {
        let mut f = fixture();
        f.projects[0].checkouts.push(worktree("/code/site.worktrees/fix", "fix"));
        f.projects.push(project("s1", "Server", "/home/u"));
        f.favorites.push(Favorite { label: "site".into(), path: "/code/site/".into() });
        f.recents = ["/code/api", "/code/site.worktrees/fix", "/home/u"].map(String::from).to_vec();
        let folder = |e: &Entry| (kind(e) == "folder").then(|| e.detail.clone());
        let folders: Vec<String> = f.entries().iter().filter_map(folder).collect();
        assert_eq!(folders, ["/code/trunkr", "~"]);
    }

    /// A folder below the home folder says `~`, and is found by its whole path as well.
    #[test]
    fn a_folder_at_home_is_shown_short() {
        let mut f = fixture();
        f.projects.push(project("s1", "Server", "/home/u/code/server"));
        f.recents = vec!["/home/u/notes".into()];
        let entries = f.entries();
        assert_eq!(labelled(&entries, "Server").detail, "~/code/server");
        assert_eq!(labelled(&entries, "notes").detail, "~/notes");
        let found = shape(&rows(&entries, "/home/u/notes", &[]));
        assert!(found.contains(&"folder:notes".to_string()), "{found:?}");
    }

    /// Every workspace of before is found by its name: a project's lead as the project, any other
    /// as its saved tab, in the project's folder or in a worktree of it.
    #[test]
    fn a_projects_other_entries_are_its_saved_tabs() {
        let mut f = fixture();
        f.projects[1].checkouts[0].saved.push(saved("w3", "Dev server"));
        let fix = Checkout { saved: vec![saved("w4", "Review")], ..worktree("/w/fix", "fix") };
        f.projects[1].checkouts.push(fix);
        let entries = f.entries();
        let of = |e: &&Entry| ["project", "saved"].contains(&kind(e));
        let rows_of: Vec<(&str, &str, &str)> =
            entries.iter().filter(of).map(|e| (&*e.key, &*e.label, &*e.detail)).collect();
        let want = [
            ("ws:w2", "Website", "/code/site"),
            ("ws:w1", "Backend", "/code/api"),
            ("ws:w3", "Dev server", "Saved tab · Backend"),
            ("ws:w4", "Review", "Saved tab · Backend"),
        ];
        assert_eq!(rows_of, want);
        assert_eq!(labelled(&entries, "Backend").target, Target::Project { id: "w1".into() });
        assert_eq!(labelled(&entries, "Review").target, Target::SavedTab { id: "w4".into() });
        assert_eq!(shape(&rows(&entries, "dev server", &[])), ["# Saved tabs", "saved:Dev server"]);
    }

    /// Worktrees come up once something is typed, by branch, by the name the user gave one or by
    /// project; before that only one used lately does.
    #[test]
    fn worktrees_are_listed_only_for_what_is_typed() {
        let mut f = fixture();
        let named = Checkout { name: Some("Header".into()), ..worktree("/w/header", "fix/7-hd") };
        let gone = Checkout { gone: true, ..worktree("/w/gone", "old") };
        f.projects[1].checkouts.extend([worktree("/w/cart", "feat/cart"), named, gone]);
        let entries = f.entries();
        let line = |label: &str| {
            let e = labelled(&entries, label);
            (e.key.clone(), e.detail.clone())
        };
        assert_eq!(line("feat/cart"), ("wt:/w/cart".into(), "Backend".into()));
        assert_eq!(line("Header"), ("wt:/w/header".into(), "Backend · fix/7-hd".into()));
        assert!(!entries.iter().any(|e| e.key == "wt:/w/gone"));
        let target = Target::Checkout { project: "/code/api".into(), folder: "/w/cart".into() };
        assert_eq!(labelled(&entries, "feat/cart").target, target);

        assert!(!shape(&rows(&entries, "", &[])).iter().any(|row| row.starts_with("worktree")));
        let recent = shape(&rows(&entries, "", &mru(&["wt:/w/cart"])));
        assert_eq!(recent[..2], ["# Recent", "worktree:feat/cart"]);
        for query in ["cart", "backend feat"] {
            let found = shape(&rows(&entries, query, &[]));
            assert!(found.contains(&"worktree:feat/cart".to_string()), "{query}: {found:?}");
        }
        let by_branch = shape(&rows(&entries, "7-hd", &[]));
        assert_eq!(by_branch, ["# Worktrees", "worktree:Header"]);
    }

    /// WHEN something is typed THEN the pages it names are listed, five at most and under what else is
    /// called so; the list of all of them has the rest.
    #[test]
    fn a_few_pages_are_found_by_their_names() {
        let mut entries = fixture().entries();
        entries.extend((1..=7).map(|n| {
            let target = Target::Page { id: n.to_string() };
            entry(format!("page:{n}"), format!("Website sketch {n}"), String::new(), target)
        }));
        let found = shape(&rows(&entries, "website", &[]));
        assert_eq!(found[..3], ["# Projects", "project:Website", "# Pages"], "{found:?}");
        assert_eq!(found.iter().filter(|row| row.starts_with("page:")).count(), PAGES_MAX);
        assert_eq!(shape(&rows(&entries, "sketch 7", &[])), ["# Pages", "page:Website sketch 7"]);
    }

    /// One row per installed agent, before the actions.
    #[test]
    fn an_agent_is_started_by_its_name() {
        let mut f = fixture();
        f.agents = vec![("claude", "Claude Code"), ("codex", "Codex")];
        let entries = f.entries();
        let actions = shape(&rows(&entries, ">", &[]));
        assert_eq!(actions[1..3], ["action:New agent: Claude Code", "action:New agent: Codex"]);
        let found = entries_of(&rows(&entries, "codex", &[]));
        assert_eq!(found[0].target, Target::NewAgent { id: "codex".into() });
        // Those that run stand before a new one, whatever their panes are called.
        f.panes = vec![pane(3, "Coupon codes", "Working"), pane(4, "Codex", "")];
        let entries = f.entries();
        let found = shape(&rows(&entries, "codex", &[]));
        let want = ["# Panes", "pane:Codex", "pane:Coupon codes", "# Actions"];
        assert_eq!(found[..4], want);
        // Its second line says what its name does not.
        assert_eq!(labelled(&entries, "Coupon codes").detail, "Codex · Backend · fix/api · Tests");
        assert_eq!(labelled(&entries, "Codex").detail, "Backend · fix/api · Tests");
    }

    #[test]
    fn repairs_a_favorite_whose_label_is_its_whole_path() {
        let mut f = fixture();
        f.favorites = vec![Favorite { label: "/a/b/proj".into(), path: "/a/b/proj".into() }];
        let entries = f.entries();
        assert_eq!(entries.iter().find(|e| kind(e) == "folder").unwrap().label, "proj");
    }

    /// #1228: hidden is out of the sidebar and Home, not out of the picker.
    #[test]
    fn a_hidden_project_is_listed_last_and_found() {
        let mut f = fixture();
        f.projects.insert(0, Project { hidden: true, ..project("w3", "Parked", "/code/old") });
        let entries = f.entries();
        let names: Vec<&str> =
            entries.iter().filter(|e| kind(e) == "project").map(|e| &*e.label).collect();
        assert_eq!(names, ["Website", "Backend", "Parked"]);
        let parked = labelled(&entries, "Parked");
        assert_eq!((&*parked.detail, &*parked.key), ("Hidden · /code/old", "ws:w3"));
        assert!(shape(&rows(&entries, "", &[])).contains(&"project:Parked".to_string()));
        assert_eq!(shape(&rows(&entries, "parked", &[])), ["# Projects", "project:Parked"]);
    }

    #[test]
    fn an_ssh_profile_shows_its_destination_and_groups() {
        let entries = fixture().entries();
        assert_eq!(labelled(&entries, "core-sw01").detail, "root@core-sw01.lan:2222 · Datacenter");
        assert_eq!(labelled(&entries, "bastion").detail, "~/.ssh/config");
        let dest = |label: &str| match &labelled(&entries, label).target {
            Target::Ssh { dest, .. } => dest.clone(),
            _ => panic!("not ssh"),
        };
        assert_eq!(dest("core-sw01"), "root@core-sw01.lan:2222");
        assert_eq!(dest("bastion"), "bastion");
    }

    #[test]
    fn reads_the_prefixes_only_at_the_very_start() {
        assert_eq!(parse_query(">tidy"), (Scope::Action, "tidy"));
        assert_eq!(parse_query("> tidy "), (Scope::Action, "tidy"));
        assert_eq!(parse_query("@core"), (Scope::Ssh, "core"));
        assert_eq!(parse_query("  @core"), (Scope::Ssh, "core"));
        assert_eq!(parse_query("core@x"), (Scope::All, "core@x"));
        assert_eq!(parse_query(""), (Scope::All, ""));
        // JavaScript's trim: a pasted BOM goes, U+0085 stays.
        assert_eq!(parse_query("\u{feff}@host"), (Scope::Ssh, "host"));
        assert_eq!(parse_query("\u{85}x"), (Scope::All, "\u{85}x"));
    }

    #[test]
    fn an_empty_query_lists_favorites_projects_ssh_folders_and_no_actions() {
        let want = [
            "# Favorites",
            "folder:trunkr",
            "# Projects",
            "project:Website",
            "project:Backend",
            "# Servers",
            "ssh:core-sw01",
            "ssh:edge-fw",
            "ssh:bastion",
            "# Folders",
            "folder:lib",
            "folder:scratch",
            "+ Just start",
            "+ Add project…",
        ];
        assert_eq!(shape(&rows(&fixture().entries(), "", &[])), want);
    }

    #[test]
    fn recently_used_comes_first_and_is_not_repeated() {
        let recent = mru(&["action:settings", "ssh:p:p2", "ws:w1"]);
        let want = [
            "# Recent",
            "action:Settings",
            "ssh:edge-fw",
            "project:Backend",
            "# Favorites",
            "folder:trunkr",
            "# Projects",
            "project:Website",
            "# Servers",
            "ssh:core-sw01",
            "ssh:bastion",
            "# Folders",
            "folder:lib",
            "folder:scratch",
            "+ Just start",
            "+ Add project…",
        ];
        assert_eq!(shape(&rows(&fixture().entries(), "", &recent)), want);
    }

    #[test]
    fn recent_is_capped_and_skips_keys_that_no_longer_resolve() {
        let entries = fixture().entries();
        let top = shape(&rows(&entries, "", &mru(&["ssh:p:gone", "action:settings"])));
        assert_eq!(top[..2], ["# Recent", "action:Settings"]);
        let mut f = fixture();
        f.recents = (0..12).map(|i| format!("/r/{i}")).collect();
        let keys: Vec<String> = (0..12).map(|i| format!("folder:/r/{i}")).collect();
        let shown = shape(&rows(&f.entries(), "", &keys));
        let end = shown.iter().position(|s| s == "# Favorites").unwrap();
        assert_eq!(end - 1, RECENT_MAX);
        assert_eq!(shown[1], "folder:0");
    }

    #[test]
    fn an_empty_section_gets_no_heading() {
        let mut f = fixture();
        (f.favorites, f.profiles, f.hosts) = (vec![], vec![], vec![]);
        let shown = shape(&rows(&f.entries(), "", &[]));
        assert!(!shown.contains(&"# Favorites".to_string()));
        assert!(!shown.contains(&"# Servers".to_string()));
    }

    #[test]
    fn the_prefixes_narrow_to_their_section() {
        let entries = fixture().entries();
        let actions = rows(&entries, ">", &[]);
        assert_eq!(actions[0], Row::Heading("Actions"));
        assert!(entries_of(&actions).iter().all(|e| kind(e) == "action"));
        assert_eq!(entries_of(&actions).len(), ACTIONS.len());
        let first = entries_of(&rows(&entries, ">", &mru(&["action:flip-split", "ssh:p:p1"])));
        assert_eq!(first[0].key, "action:flip-split");
        // A key listed twice ranks by its last place.
        let twice = mru(&["action:settings", "action:home", "action:settings"]);
        assert_eq!(entries_of(&rows(&entries, ">", &twice))[0].key, "action:home");
        let add = "+ Add server…";
        let ssh = ["# Servers", "ssh:core-sw01", "ssh:edge-fw", "ssh:bastion", add];
        assert_eq!(shape(&rows(&entries, "@", &[])), ssh);
        // A bare word is also offered as an ad-hoc host, after the real hits.
        let edge = ["# Servers", "ssh:edge-fw", "ssh:Connect to edge", "+ Add server…"];
        assert_eq!(shape(&rows(&entries, "@edge", &[])), edge);
        assert_eq!(shape(&rows(&entries, "@datacenter", &[]))[..2], ["# Servers", "ssh:core-sw01"]);
        assert!(entries_of(&rows(&entries, ">trunkr", &[])).iter().all(|e| kind(e) == "action"));
        assert!(entries_of(&rows(&entries, "@settings", &[])).iter().all(|e| kind(e) == "ssh"));
    }

    /// Ctrl+K and Enter goes to the first agent that waits.
    #[test]
    fn the_selection_starts_on_the_first_row() {
        let mut f = fixture();
        f.panes = vec![pane(2, "Reviewer", NEEDS_YOU)];
        let entries = f.entries();
        let list = rows(&entries, "", &mru(&["ws:w1"]));
        assert_eq!(start_selection(&list, ""), Some(1));
        assert_eq!(list[1].entry().unwrap().label, "Reviewer");
        assert_eq!(start_selection(&[], ""), None);
    }

    /// What answers a query best comes first and is what Enter takes; what has but the letters of
    /// it is listed, and Enter does nothing, above all no connection.
    #[test]
    fn enter_takes_only_what_says_what_was_typed() {
        let mut f = fixture();
        f.projects.push(project("w3", "Commit rules", "/code/rules"));
        f.projects.push(project("w4", "Customer portal: internationalisation", "/code/portal"));
        f.profiles = vec![profile("p1", "New server", "n.lan", None, None)];
        let entries = f.entries();
        // With what Settings finds for it.
        let rows = |query: &str| {
            let found = [("Theme", Some("set-theme")), ("Settings", None)];
            let found = found.into_iter().filter(|(label, _)| label.to_lowercase() == query);
            let setting = |(label, row): (&str, _)| {
                let target = Target::Setting { page: "Appearance", row };
                entry(format!("setting:{label}"), label.into(), "Settings".into(), target)
            };
            let all: Vec<Entry> = entries.iter().cloned().chain(found.map(setting)).collect();
            rows(&all, query, &[])
        };
        let first = |query: &str| {
            let shown = rows(query);
            let at = start_selection(&shown, query);
            at.map(|at| shown[at].entry().unwrap().label.clone())
        };
        assert_eq!(first("commit").as_deref(), Some("Commit"), "an action over a project");
        assert_eq!(first("git panel").as_deref(), Some("Git panel"));
        assert_eq!(first("git").as_deref(), Some("Git panel"));
        assert_eq!(first("theme").as_deref(), Some("Theme"), "not Fetch");
        assert_eq!(first("server").as_deref(), Some("Add server…"), "the connection last");
        assert_eq!(first("new server").as_deref(), Some("New server"), "it is called that");
        assert!(rows("duplicate").is_empty());
        // Listed for its initials, and for Enter to do nothing.
        assert_eq!(shape(&rows("nese")), ["# Servers", "ssh:New server"]);
        assert_eq!(first("nese"), None);
        // A page of Settings that is an action too is listed once.
        assert_eq!(shape(&rows("settings"))[..2], ["# Actions", "action:Settings"]);
        assert!(!shape(&rows("settings")).contains(&"setting:Settings".into()));
    }

    /// A blocked pane leads the list with nothing typed (#276). With none blocked the list opens
    /// as it always did, the panes last.
    #[test]
    fn a_pane_that_needs_you_leads_the_empty_list() {
        let mut f = fixture();
        f.panes = vec![pane(1, "Quiet", ""), pane(2, "Agent", NEEDS_YOU)];
        let shown = shape(&rows(&f.entries(), "", &mru(&["ws:w1"])));
        assert_eq!(shown[..4], ["# Needs you", "pane:Agent", "# Recent", "project:Backend"]);
        assert_eq!(shown[shown.len() - 4..shown.len() - 2], ["# Panes", "pane:Quiet"]);
        f.panes.remove(1);
        let shown = shape(&rows(&f.entries(), "", &mru(&["ws:w1"])));
        assert_eq!(shown[0], "# Recent");
        assert_eq!(shown[shown.len() - 4..shown.len() - 2], ["# Panes", "pane:Quiet"]);
    }

    #[test]
    fn panes_are_found_by_name_tab_place_and_status_the_blocked_first() {
        let mut f = fixture();
        f.panes = vec![pane(1, "worker a", "Done"), pane(2, "worker b", NEEDS_YOU)];
        let entries = f.entries();
        for query in ["worker", "worker tests", "fix/api", "codex", "needs you", "needs api"] {
            let hits = entries_of(&rows(&entries, query, &[]));
            let panes: Vec<&Entry> = hits.iter().filter(|e| kind(e) == "pane").collect();
            assert_eq!(panes[0].label, "worker b", "{query}");
        }
        assert!(entries_of(&rows(&entries, "@", &[])).iter().all(|e| kind(e) == "ssh"));
        assert!(entries_of(&rows(&entries, ">", &[])).iter().all(|e| kind(e) == "action"));
    }

    #[test]
    fn a_query_reaches_every_kind_best_section_first() {
        let entries = fixture().entries();
        let mut headings: Vec<String> =
            shape(&rows(&entries, "e", &[])).into_iter().filter(|s| s.starts_with("# ")).collect();
        headings.sort();
        assert_eq!(headings, ["# Actions", "# Folders", "# Projects", "# Servers"]);
        assert_eq!(entries_of(&rows(&entries, "core", &[]))[0].label, "core-sw01");
        assert_eq!(
            shape(&rows(&entries, "tidy", &[]))[..2],
            ["# Actions", "action:Even out panes"]
        );
        // The old names still find their actions.
        let finds = |query: &str, action: &str| {
            assert!(
                shape(&rows(&entries, query, &[])).contains(&format!("action:{action}")),
                "{query:?} no longer finds {action}"
            );
        };
        finds("tidy panes", "Even out panes");
        finds("split top/bottom", "Split down");
        finds("split side by side", "Split right");
        finds("toggle right sidebar", "Show or hide the right sidebar");
        finds("right panel", "Go to the right sidebar");
        finds("git", "Git panel");
        finds("find in terminal", "Find");
        assert_eq!(shape(&rows(&entries, "trunkr", &[]))[0], "# Folders");
        assert!(shape(&rows(&entries, "settings", &[])).contains(&"action:Settings".to_string()));
        assert!(rows(&entries, "zzzzqqq", &[]).is_empty());
    }

    #[test]
    fn the_keyboard_skips_headings_and_clamps() {
        let shown = rows(&fixture().entries(), "", &[]);
        let at: Vec<usize> =
            (0..shown.len()).filter(|&i| matches!(shown[i], Row::Entry(_))).collect();
        // Under the last one stand "Just start" and "Add project…", which the arrows reach too.
        let last = *at.last().unwrap() + 2;
        assert!(matches!(shown[last], Row::Last(_)));
        // Row 1 is the favorite, row 2 the Projects heading, row 3 the first project.
        assert_eq!(move_selection(&shown, Some(1), 1), Some(3));
        assert_eq!(move_selection(&shown, Some(3), -1), Some(1));
        assert_eq!(move_selection(&shown, Some(1), -1), Some(1));
        assert_eq!(move_selection(&shown, Some(last), 1), Some(last));
        assert_eq!(move_selection(&shown, Some(1), 3), Some(at[3]));
        assert_eq!(move_selection(&shown, Some(1), 100), Some(last));
        assert_eq!(move_selection(&shown, Some(last), -100), Some(1));
        // From nowhere, a heading or a stale index: to the first entry.
        assert_eq!(move_selection(&shown, None, 1), Some(at[0]));
        assert_eq!(move_selection(&shown, Some(0), 1), Some(at[0]));
        assert_eq!(move_selection(&shown, Some(999), 1), Some(at[0]));
        assert_eq!(move_selection(&[], Some(0), 1), None);
    }

    #[test]
    fn push_mru_moves_a_key_to_the_front_once_and_caps() {
        assert_eq!(push_mru(&mru(&["a", "b", "c"]), "c"), ["c", "a", "b"]);
        let long: Vec<String> = (0..40).map(|i| i.to_string()).collect();
        let pushed = push_mru(&long, "x");
        assert_eq!((pushed.len(), pushed[0].as_str(), pushed[29].as_str()), (30, "x", "28"));
    }

    #[test]
    fn an_adhoc_tab_is_named_after_its_destination() {
        let entries = fixture().entries();
        assert_eq!(labelled(&entries, "core-sw01").tab_name(), "core-sw01");
        assert_eq!(adhoc_entry("u@127.0.0.1:1").unwrap().tab_name(), "u@127.0.0.1:1");
    }

    #[test]
    fn a_user_or_port_makes_the_adhoc_entry_lead() {
        let entries = fixture().entries();
        let shown = rows(&entries, "@root@core-sw02", &[]);
        assert_eq!(shape(&shown)[..2], ["# Servers", "ssh:Connect to root@core-sw02"]);
        assert_eq!(start_selection(&shown, "@root@core-sw02"), Some(1));
        let d = Destination { host: "core-sw02".into(), user: Some("root".into()), port: None };
        assert_eq!(adhoc_ref(&shown), Some(d));
        let shown = rows(&entries, "@10.0.0.9:2200", &[]);
        assert_eq!(shape(&shown)[1], "ssh:Connect to 10.0.0.9:2200");
        let d = Destination { host: "10.0.0.9".into(), user: None, port: Some(2200) };
        assert_eq!(adhoc_ref(&shown), Some(d));
    }

    #[test]
    fn a_bare_word_leads_only_without_hits_and_an_alias_is_not_doubled() {
        let entries = fixture().entries();
        let add = "+ Add server…";
        let newbox = shape(&rows(&entries, "@newbox", &[]));
        assert_eq!(newbox, ["# Servers", "ssh:Connect to newbox", add]);
        let edge = ["# Servers", "ssh:edge-fw", "ssh:Connect to edge", "+ Add server…"];
        assert_eq!(shape(&rows(&entries, "@edge", &[])), edge);
        assert_eq!(shape(&rows(&entries, "@bastion", &[])), ["# Servers", "ssh:bastion", add]);
    }

    #[test]
    fn no_adhoc_entry_for_what_is_no_destination() {
        let entries = fixture().entries();
        let refused = [
            "@",
            "@ ",
            "root@host",
            ">root@host",
            "@root@has space",
            "@-oProxyCommand=calc",
            "@root@-oProxyCommand=calc",
            "@host:0",
            "@host:99999",
            "@[::1",
            "@a\"b@host",
        ];
        for q in refused {
            assert_eq!(adhoc_ref(&rows(&entries, q, &[])), None, "{q}");
        }
        assert_eq!(adhoc_entry(""), None);
        assert_eq!(adhoc_entry("a b"), None);
        // The same destinations without the defect do get one.
        assert!(adhoc_ref(&rows(&entries, "@root@host", &[])).is_some());
        assert!(adhoc_ref(&rows(&entries, "@host:22", &[])).is_some());
    }

    #[test]
    fn backspace_on_an_ssh_row_fills_its_destination() {
        let entries = fixture().entries();
        let (core, bastion) = (labelled(&entries, "core-sw01"), labelled(&entries, "bastion"));
        let folder = entries.iter().find(|e| kind(e) == "folder");
        let at_end = |e: Option<&Entry>| ssh_backspace_fill(e, true, true, "@core");
        assert_eq!(at_end(Some(core)).as_deref(), Some("@root@core-sw01.lan:2222"));
        assert_eq!(at_end(Some(bastion)).as_deref(), Some("@bastion"));
        assert_eq!(at_end(folder), None);
        assert_eq!(at_end(None), None);
        // After typing, with the caret elsewhere, or when the field holds that form already.
        assert_eq!(ssh_backspace_fill(Some(core), false, true, "@core"), None);
        assert_eq!(ssh_backspace_fill(Some(core), true, false, "@core"), None);
        assert_eq!(ssh_backspace_fill(Some(bastion), true, true, "@bastion"), None);
        let back = at_end(Some(core)).unwrap();
        let user = Some("root".to_string());
        let d = Destination { host: "core-sw01.lan".into(), user, port: Some(2222) };
        assert_eq!(adhoc_entry(&back[1..]).map(|e| e.target), Some(adhoc_target(d)));
    }

    fn adhoc_target(d: Destination) -> Target {
        Target::Ssh { dest: d.text(), reference: SshRef::Adhoc(d) }
    }

    /// The exact destination of a saved profile must not lead with a bare twin: the profile row
    /// connects with its key and password.
    #[test]
    fn a_profiles_own_destination_opens_the_profile() {
        let mut f = fixture();
        f.profiles.push(profile("pp", "Prod", "prod.example.com", Some("deploy"), Some(2222)));
        let entries = f.entries();
        let first = |q: &str| entries_of(&rows(&entries, q, &[]))[0].label.clone();
        let exact = "@deploy@prod.example.com:2222";
        assert_eq!(adhoc_ref(&rows(&entries, exact, &[])), None);
        assert_eq!(first(exact), "Prod");
        let fill = ssh_backspace_fill(Some(labelled(&entries, "Prod")), true, true, "@prod");
        assert_eq!(fill.as_deref(), Some(exact));
        // Without the user it is another connection: offered, after the profile.
        let other = entries_of(&rows(&entries, "@prod.example.com:2222", &[]));
        assert_eq!(other[0].label, "Prod");
        assert_eq!(other.last().unwrap().label, "Connect to prod.example.com:2222");
        assert_eq!(first("@root@prod.example.com:2222"), "Connect to root@prod.example.com:2222");
    }

    #[test]
    fn offers_only_what_main_would_accept() {
        assert_eq!(adhoc_entry(&"a".repeat(300)), None);
        assert_eq!(adhoc_entry(&format!("u@{}", "a".repeat(300))), None);
        assert!(adhoc_entry(&"a".repeat(255)).is_some());
    }

    #[test]
    fn fuzzy_keeps_subsequences_best_first() {
        let items = vec!["Trunkr", "my-project", "notes", "media-server"];
        let key = |s: &&str| s.to_string();
        assert_eq!(fuzzy_filter(items.clone(), "   ", key), items);
        assert_eq!(fuzzy_filter(items.clone(), "mp", key), ["my-project"]);
        assert!(fuzzy_filter(items, "TNK", key).contains(&"Trunkr"));
        assert_eq!(fuzzy_filter(vec!["abxxxc", "abc"], "abc", key)[0], "abc");
        // Positions in UTF-16 units: the emoji counts two, so "xabc" starts earlier.
        let emoji = vec!["\u{1F600}abc", "xabc"];
        assert_eq!(fuzzy_filter(emoji, "abc", key), ["xabc", "\u{1F600}abc"]);
        // Words in any order; scattered letters stand beside none of them.
        let items = vec!["hide other rows", "new author", "horst"];
        assert_eq!(fuzzy_filter(items.clone(), "hor", key), ["horst", "new author"]);
        assert_eq!(fuzzy_filter(items.clone(), "author NEW", key), ["new author"]);
        assert_eq!(fuzzy_filter(items, "hoo", key), ["hide other rows"]);
    }

    /// A row the user cannot tell the reason of stays away while others say what was typed.
    #[test]
    fn an_actions_own_words_count_once_they_are_told_apart() {
        let action = |id: &str| {
            let a = ACTIONS.iter().find(|a| a.id == id).unwrap();
            let target = Target::Action { id: a.id, keywords: a.keywords };
            entry(format!("action:{id}"), a.name.into(), String::new(), target)
        };
        let beside = "Tab".into();
        let target = Target::Pane { id: 1, needs_you: false, agent: String::new(), beside };
        let horst = entry("pane:1".into(), "Horst".into(), "shop".into(), target);
        let again = [action("restart"), action("reconnect")];
        let entries = [action("split-col"), action("git-pull"), action("git"), horst];
        let entries = [&entries[..], &again].concat();
        let found = |query: &str| -> Vec<String> {
            entries_of(&rows(&entries, query, &[])).iter().map(|e| e.label.clone()).collect()
        };
        assert_eq!(found("hor"), ["Horst"]);
        assert_eq!(found("hori"), ["Split down"]);
        assert_eq!(found("git"), ["Git panel", "Pull"], "a whole word is enough");
        assert_eq!(found("pull git"), ["Pull"]);
        assert_eq!(found("spdo"), ["Split down"], "the beginnings of its words");
        assert_eq!(found("splt"), ["Split down"], "a letter left out");
        assert_eq!(found("try again"), ["Reconnect", "Restart"], "as the button in the pane");
    }

    /// #161: a real match on a long key can score below zero and is still a match.
    #[test]
    fn fuzzy_keeps_a_long_match_with_a_negative_score() {
        let key = format!("label {}trunkr", "z".repeat(600));
        let kept = fuzzy_filter(vec![key.clone()], "label trunkr", |s: &String| s.clone());
        assert_eq!(kept, [key]);
    }

    #[test]
    fn label_from_cwd_takes_the_last_segment() {
        assert_eq!(label_from_cwd("/a/b/proj"), "proj");
        assert_eq!(label_from_cwd("C:\\x\\y\\"), "y");
        assert_eq!(label_from_cwd(""), "terminal");
        assert_eq!(label_from_cwd("/"), "/");
    }

    fn state(flags: &[Flag]) -> ActionState {
        ActionState {
            flags: flags.to_vec(),
            has_tab: true,
            can_flip: true,
            other_tabs: true,
            finished_tabs: true,
            has_closed_tab: true,
            has_project: true,
            has_repo: true,
            has_worktree: true,
            restarts: true,
            reconnects: true,
            clears: true,
            terminal: true,
            makes_project: true,
            agents_rest: true,
            continues: true,
            accounts: true,
        }
    }

    fn ids(s: &ActionState) -> Vec<&'static str> {
        available_actions(s).iter().map(|a| a.id).collect()
    }

    const ALL_FLAGS: [Flag; 4] = [Flag::Sftp, Flag::BrowserPane, Flag::PortForwards, Flag::Library];
    const LIBRARY: [&str; 5] =
        ["library", "library-servers", "library-skills", "library-plugins", "library-import"];

    #[test]
    fn action_ids_are_unique_and_all_are_offered_when_allowed() {
        let all: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        assert_eq!(ids(&state(&ALL_FLAGS)), all);
    }

    #[test]
    fn a_flag_gates_exactly_its_own_actions() {
        let off = ids(&state(&[]));
        let gated = [
            (Flag::Sftp, &["sftp"][..]),
            (Flag::BrowserPane, &["browser-pane"]),
            (Flag::PortForwards, &["port-forwards"]),
            (Flag::Library, &LIBRARY),
        ];
        let flagged: usize = gated.iter().map(|(_, own)| own.len()).sum();
        assert_eq!(off.len(), ACTIONS.len() - flagged);
        for (flag, own) in gated {
            let others: Vec<Flag> = ALL_FLAGS.into_iter().filter(|f| *f != flag).collect();
            let got = ids(&state(&others));
            for id in own {
                assert!(!off.contains(id) && !got.contains(id), "{id}");
            }
            assert_eq!(got.len(), ACTIONS.len() - own.len());
        }
    }

    #[test]
    fn tab_actions_need_a_tab_and_flip_and_reopen_their_state() {
        let no_tab = ids(&ActionState { has_tab: false, ..state(&ALL_FLAGS) });
        let tab_only = [
            "close-tab",
            "find",
            "split-row",
            "split-col",
            "close-pane",
            "maximize",
            "even",
            "overview",
            "flip-split",
            "browser-pane",
            "rename-tab",
            "rename-pane",
        ];
        for id in tab_only {
            assert!(!no_tab.contains(&id), "{id}");
        }
        for id in [
            "new-tab",
            "new-worktree",
            "add-project",
            "add-server-project",
            "clone-repository",
            "new-saved-tab",
            "hide-project",
            "home",
            "settings",
            "sidebar",
            "side-panel",
            "git",
            "commit",
            "git-pull",
            "git-push",
            "git-fetch",
            "git-history",
            "git-pull-request",
            "git-all-of-branch",
            "git-switch",
            "memory",
            "files",
            "library",
        ] {
            assert!(no_tab.contains(&id), "{id}");
        }
        let no_flip = ids(&ActionState { can_flip: false, ..state(&ALL_FLAGS) });
        assert!(!no_flip.contains(&"flip-split"));
        let nothing_closed = ids(&ActionState { has_closed_tab: false, ..state(&ALL_FLAGS) });
        assert!(!nothing_closed.contains(&"reopen-tab"));
        let alone =
            ids(&ActionState { other_tabs: false, finished_tabs: false, ..state(&ALL_FLAGS) });
        assert!(!alone.contains(&"close-others") && !alone.contains(&"close-finished"));
        let folder = ids(&ActionState { has_repo: false, ..state(&ALL_FLAGS) });
        assert!(!folder.contains(&"new-worktree") && folder.contains(&"hide-project"));
        assert!(!folder.contains(&"worktree-setup") && !folder.contains(&"clean-up-worktrees"));
        let hidden = ids(&ActionState { has_project: false, ..state(&ALL_FLAGS) });
        assert!(!hidden.contains(&"hide-project") && hidden.contains(&"new-worktree"));
        assert!(!hidden.contains(&"project-note") && no_tab.contains(&"project-note"));
        let own_folder = ids(&ActionState { has_worktree: false, ..state(&ALL_FLAGS) });
        assert!(!own_folder.contains(&"remove-worktree"));
        let runs = ids(&ActionState { restarts: false, reconnects: false, ..state(&ALL_FLAGS) });
        assert!(!runs.contains(&"restart") && !runs.contains(&"reconnect"));
        let agents = ids(&ActionState { clears: false, ..state(&ALL_FLAGS) });
        assert!(!agents.contains(&"clear-terminal") && runs.contains(&"clear-terminal"));
        assert!(agents.contains(&"select-terminal"));
        let page = ids(&ActionState { clears: false, terminal: false, ..state(&ALL_FLAGS) });
        assert!(!page.contains(&"select-terminal"));
        let none_rests = ids(&ActionState { agents_rest: false, ..state(&ALL_FLAGS) });
        assert!(!none_rests.contains(&"go-on") && runs.contains(&"go-on"));
        let shell = ids(&ActionState { continues: false, accounts: false, ..state(&ALL_FLAGS) });
        assert!(!shell.contains(&"continue-with") && !shell.contains(&"switch-account"));
    }

    /// What a shortcut does stands here too, all but what needs no command: this list, the
    /// clipboard, and the shortcut that brings the window up.
    #[test]
    fn what_a_shortcut_does_is_an_action() {
        let missing = crate::keybindings::ACTIONS.iter().map(|def| def.id);
        let missing: Vec<&str> =
            missing.filter(|id| !ACTIONS.iter().any(|action| action.id == *id)).collect();
        assert_eq!(missing, ["launcher", "copy", "paste", "bring-to-front"]);
    }

    #[test]
    fn a_favorite_can_go() {
        let config = serde_json::json!({"favorites": [
            {"label": "a", "path": "/a"}, {"label": "b", "path": "/b", "id": "x"}, 3]});
        let next = without_favorite(config.as_object().unwrap(), "/a");
        assert_eq!(
            next["favorites"],
            serde_json::json!([{"label": "b", "path": "/b", "id": "x"}, 3])
        );
        assert_eq!(without_favorite(&next, "/c"), next);
    }
}
