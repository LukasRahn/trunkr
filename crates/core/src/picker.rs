//! The Ctrl+K picker (#16), ported from Electron's `src/shared/picker.ts`, `fuzzy.ts` and
//! `picker-actions.ts` at 1d9af70f: one list for everything a user opens by name — folders and
//! favorites, workspaces, SSH profiles and `~/.ssh/config` aliases, actions, and the panes open
//! now (#276). Pure: which entries exist, which rows a query shows in which order, and how the
//! keyboard moves over them.
//!
//! An SSH entry carries a reference (a profile id or a config alias) and a display line, never
//! connection data. The one exception is the ad-hoc entry, `@user@host:port`: it carries that
//! destination and nothing else, checked as main checks it before a spawn.

use crate::js::js_space;
use crate::layout::PaneId;
use crate::ssh::{Destination, SshRef, adhoc_allowed, parse_destination};
use std::collections::{HashMap, HashSet};

/// What Enter on an entry opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Folder {
        path: String,
        fav: bool,
    },
    Workspace {
        id: String,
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
    /// A layout (#940): a layout file's id, `None` for the default. Listed with the actions.
    Layout {
        id: Option<String>,
    },
    /// A copy of a layout or a mod that is the user's (#1024): `mod_id` `None` for the layout
    /// that shows. Listed with the actions.
    Duplicate {
        mod_id: Option<String>,
    },
    /// A block to open as a pane beside the active one (#940), by its id. Listed with the actions.
    BlockPane {
        block: String,
    },
    /// An open pane; `needs_you`: it is blocked on the user.
    Pane {
        id: PaneId,
        needs_you: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Stable across opens and unique in the list: the recent-use list stores it.
    pub key: String,
    pub label: String,
    /// The second line: a path, `user@host:port`, …; searched along with the label.
    pub detail: String,
    pub target: Target,
    /// A blocked pane's state at the end of its row: its word and that word's colour.
    pub badge: Option<(String, u32)>,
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
            Target::Workspace { .. } => Kind::Workspace,
            Target::Ssh { .. } => Kind::Ssh,
            Target::Action { .. }
            | Target::Layout { .. }
            | Target::Duplicate { .. }
            | Target::BlockPane { .. } => Kind::Action,
            Target::Pane { .. } => Kind::Pane,
        }
    }

    fn needs_you(&self) -> bool {
        matches!(self.target, Target::Pane { needs_you: true, .. })
    }

    fn search_key(&self) -> String {
        let keywords = match self.target {
            Target::Action { keywords, .. } => keywords,
            Target::Layout { .. } => LAYOUT_KEYWORDS,
            Target::Duplicate { .. } => DUPLICATE_KEYWORDS,
            Target::BlockPane { .. } => BLOCK_PANE_KEYWORDS,
            Target::Pane { needs_you: true, .. } => NEEDS_YOU,
            _ => "",
        };
        let word = self.badge.as_ref().map_or("", |(word, _)| word.as_str());
        // In the order a row reads, the word first: a query matches its letters in order.
        let parts = [self.label.as_str(), word, self.detail.as_str(), keywords];
        parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Folder,
    Workspace,
    Ssh,
    Action,
    Pane,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Folder => "Folders",
            Kind::Workspace => "Workspaces",
            Kind::Ssh => "SSH",
            Kind::Action => "Actions",
            Kind::Pane => "Panes",
        }
    }
}

pub struct Favorite {
    pub label: String,
    pub path: String,
}

pub struct Workspace {
    pub id: String,
    pub name: String,
    /// The synced folder; a re-link on this device (`pathLinks`) wins over it.
    pub root_cwd: String,
    pub last_opened_at: f64,
    pub hidden: bool,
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
    pub tab: String,
    pub folder: String,
    /// Its Pulse word; empty for a plain shell.
    pub status: String,
    /// Blocked on the user: the colour of that state.
    pub needs_you: Option<u32>,
}

/// What the list is built from, read off the config by the caller.
pub struct Sources<'a> {
    pub favorites: &'a [Favorite],
    /// Folder recents, most recent first.
    pub recents: &'a [String],
    pub workspaces: &'a [Workspace],
    /// This device's re-links (`pathLinks.links`): a workspace row names the folder it opens
    /// here (#1219).
    pub path_links: &'a HashMap<String, String>,
    pub ssh_profiles: &'a [SshProfile],
    pub ssh_groups: &'a [SshGroup],
    /// Host aliases from `~/.ssh/config`.
    pub config_hosts: &'a [String],
    /// The actions the current state allows ([`available_actions`]).
    pub actions: &'a [&'static ActionDef],
    pub panes: &'a [OpenPane],
}

/// The heading over blocked panes, and what finds them.
pub const NEEDS_YOU: &str = "Needs you";

/// How many recently used entries lead the list before anything is typed.
pub const RECENT_MAX: usize = 5;
/// How many keys the recent-use list keeps (more than it shows: some go stale).
pub const MRU_MAX: usize = 30;

/// The last segment of a path, `session` for none (Electron's `labelFromCwd`).
pub fn label_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(seg) if !seg.is_empty() => seg.to_string(),
        _ => "session".into(),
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
    Entry { key, label, detail, target, badge: None }
}

/// Every entry the picker can show, by kind in a fixed order: favorites, the recents that are no
/// favorite, workspaces (most recently opened first), SSH profiles (with the groups they are in),
/// config aliases, actions, panes. Ordering for display is [`rows`]' job.
pub fn build_entries(src: &Sources) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut folders = HashSet::new();
    for f in src.favorites {
        if !folders.insert(f.path.as_str()) {
            continue;
        }
        // Favorites saved by an old Windows-only split stored the whole path as the label.
        let label = if f.label == f.path { label_from_cwd(&f.path) } else { f.label.clone() };
        let target = Target::Folder { path: f.path.clone(), fav: true };
        out.push(entry(format!("folder:{}", f.path), label, f.path.clone(), target));
    }
    for p in src.recents {
        if !folders.insert(p.as_str()) {
            continue;
        }
        let target = Target::Folder { path: p.clone(), fav: false };
        out.push(entry(format!("folder:{p}"), label_from_cwd(p), p.clone(), target));
    }
    let mut workspaces: Vec<&Workspace> = src.workspaces.iter().collect();
    workspaces.sort_by(|a, b| b.last_opened_at.total_cmp(&a.last_opened_at));
    let mut ids = HashSet::new();
    for w in workspaces {
        // No id, or one listed already (a hand edit, a sync): no row of its own.
        if w.id.is_empty() || !ids.insert(w.id.as_str()) {
            continue;
        }
        let link = src.path_links.get(&format!("workspace:{}", w.id));
        let path = link.unwrap_or(&w.root_cwd);
        // A hidden one (#1228) is listed too: opening by name is how it stays within reach.
        let detail = if w.hidden { format!("hidden · {path}") } else { path.clone() };
        let target = Target::Workspace { id: w.id.clone() };
        out.push(entry(format!("ws:{}", w.id), w.name.clone(), detail, target));
    }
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
    for a in src.actions {
        let target = Target::Action { id: a.id, keywords: a.keywords };
        out.push(entry(format!("action:{}", a.id), a.name.into(), String::new(), target));
    }
    for p in src.panes {
        // A blocked pane's word stands in its badge, so the row does not say it twice.
        let word = if p.needs_you.is_some() { "" } else { p.status.as_str() };
        let parts = [word, p.tab.as_str(), p.folder.as_str()];
        let detail = parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let target = Target::Pane { id: p.id, needs_you: p.needs_you.is_some() };
        let mut row = entry(format!("pane:{}", p.id), p.name.clone(), detail, target);
        row.badge = p.needs_you.map(|colour| (p.status.clone(), colour));
        out.push(row);
    }
    out
}

/// What else finds a layout's entry.
const LAYOUT_KEYWORDS: &str = "window arrange blocks";

/// What else finds a Duplicate entry.
const DUPLICATE_KEYWORDS: &str = "copy clone edit own";

/// The Duplicate entries (#1024): "Duplicate layout" for the layout that shows (its name the
/// detail), then "Duplicate mod: <name>" for each mod, `(id, name)`; among the actions.
pub fn duplicate_entries(layout: &str, mods: &[(String, String)]) -> Vec<Entry> {
    let first = Target::Duplicate { mod_id: None };
    let layout = entry("duplicate:layout".into(), "Duplicate layout".into(), layout.into(), first);
    let entry_of = |(id, name): &(String, String)| {
        let target = Target::Duplicate { mod_id: Some(id.clone()) };
        entry(
            format!("duplicate:mod:{id}"),
            format!("Duplicate mod: {name}"),
            String::new(),
            target,
        )
    };
    std::iter::once(layout).chain(mods.iter().map(entry_of)).collect()
}

/// What else finds a block's "Open … as a pane".
const BLOCK_PANE_KEYWORDS: &str = "block pane beside split";

/// The blocks a pane can show (#940), `(id, name)`: `Open <name> as a pane`, among the actions.
pub fn block_pane_entries(blocks: &[(String, String)]) -> Vec<Entry> {
    let entry_of = |(id, name): &(String, String)| {
        let target = Target::BlockPane { block: id.clone() };
        entry(format!("block-pane:{id}"), format!("Open {name} as a pane"), String::new(), target)
    };
    blocks.iter().map(entry_of).collect()
}

/// The entries of the layouts (#940), `(id, name)` as the app offers them: `Layout: <name>`,
/// among the actions.
pub fn layout_entries(layouts: &[(Option<String>, String)]) -> Vec<Entry> {
    let entry_of = |(id, name): &(Option<String>, String)| {
        let key = format!("layout:{}", id.as_deref().unwrap_or_default());
        let target = Target::Layout { id: id.clone() };
        entry(key, format!("Layout: {name}"), String::new(), target)
    };
    layouts.iter().map(entry_of).collect()
}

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
}

/// `>` narrows to actions, `@` to SSH targets; only at the very start, so `root@host` typed as a
/// plain search stays one.
pub fn parse_query(raw: &str) -> (Scope, &str) {
    // JavaScript's trim: a pasted BOM goes, U+0085 stays.
    let q = raw.trim_start_matches(js_space);
    if let Some(rest) = q.strip_prefix('>') {
        return (Scope::Action, rest.trim_matches(js_space));
    }
    if let Some(rest) = q.strip_prefix('@') {
        return (Scope::Ssh, rest.trim_matches(js_space));
    }
    (Scope::All, q.trim_matches(js_space))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Heading(&'static str),
    Entry(Entry),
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
///   workspaces, SSH, folders and the other panes. No actions: twenty commands would bury what a
///   user opens; they are one `>` away.
/// - A prefix alone (`>` or `@`): that one section, recently used first.
/// - Text: a fuzzy match over every kind in scope, hits under their kind's heading, the section
///   with the best hit first and best first inside each, a blocked pane before any other.
///
/// No entry is listed twice, and no heading stands without an entry under it.
pub fn rows(entries: &[Entry], raw_query: &str, mru: &[String]) -> Vec<Row> {
    let (scope, text) = parse_query(raw_query);
    let in_scope: Vec<Entry> = entries
        .iter()
        .filter(|e| match scope {
            Scope::All => true,
            Scope::Action => e.kind() == Kind::Action,
            Scope::Ssh => e.kind() == Kind::Ssh,
        })
        .cloned()
        .collect();

    if text.is_empty() {
        match scope {
            Scope::Action => return section(Kind::Action.title(), by_recency(in_scope, mru)),
            Scope::Ssh => return section(Kind::Ssh.title(), by_recency(in_scope, mru)),
            Scope::All => {}
        }
        let mut recent: Vec<Entry> = Vec::new();
        for k in mru {
            if let Some(e) = in_scope.iter().find(|e| e.key == *k)
                && !recent.iter().any(|r| r.key == e.key)
            {
                recent.push(e.clone());
            }
            if recent.len() >= RECENT_MAX {
                break;
            }
        }
        let rest: Vec<&Entry> =
            in_scope.iter().filter(|e| !recent.iter().any(|r| r.key == e.key)).collect();
        let is_fav = |e: &Entry| matches!(e.target, Target::Folder { fav: true, .. });
        let of = |kind: Kind| -> Vec<Entry> {
            let wanted = |e: &&&Entry| e.kind() == kind && !is_fav(e) && !e.needs_you();
            rest.iter().filter(wanted).map(|e| (*e).clone()).collect()
        };
        let favs: Vec<Entry> = rest.iter().filter(|e| is_fav(e)).map(|e| (*e).clone()).collect();
        let blocked = in_scope.iter().filter(|e| e.needs_you()).cloned().collect();
        let mut out = section(NEEDS_YOU, blocked);
        out.extend(section("Recent", recent));
        out.extend(section("Favorites", favs));
        out.extend(section(Kind::Workspace.title(), of(Kind::Workspace)));
        out.extend(section(Kind::Ssh.title(), of(Kind::Ssh)));
        out.extend(section(Kind::Folder.title(), of(Kind::Folder)));
        out.extend(section(Kind::Pane.title(), of(Kind::Pane)));
        return out;
    }

    let mut hits = fuzzy_filter(in_scope, text, Entry::search_key);
    if scope == Scope::Ssh {
        with_adhoc(&mut hits, text, entries);
    }
    let mut order: Vec<Kind> = Vec::new();
    for h in &hits {
        if !order.contains(&h.kind()) {
            order.push(h.kind());
        }
    }
    order
        .into_iter()
        .flat_map(|kind| {
            let mut of_kind: Vec<Entry> =
                hits.iter().filter(|h| h.kind() == kind).cloned().collect();
            of_kind.sort_by_key(|e| !e.needs_you());
            section(kind.title(), of_kind)
        })
        .collect()
}

/// Adds the ad-hoc entry to an `@` query's hits. It leads the SSH section when the text can
/// only be a destination (it names a user or a port) or nothing else matched. A bare word that
/// also matches something puts it last, so "type part of the name, press Enter" keeps opening the
/// saved profile with its key and password. Not offered at all for a bare word that is a config
/// alias, nor for the exact destination of a saved profile (Backspace on that profile's row
/// produces that text, and Enter must then still open the profile).
fn with_adhoc(hits: &mut Vec<Entry>, text: &str, entries: &[Entry]) {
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
    if (explicit && !same_host) || hits.is_empty() {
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

/// The first row that can be selected (an entry, never a heading).
pub fn first_selectable(rows: &[Row]) -> Option<usize> {
    rows.iter().position(|r| matches!(r, Row::Entry(_)))
}

/// Where the selection starts: the first entry, but with nothing typed the first that is no
/// blocked pane. Ctrl+K, Enter keeps opening what it always opened; landing on a permission prompt
/// instead, the next keys would answer it. The blocked panes stay one press of Up away.
pub fn start_selection(rows: &[Row], raw_query: &str) -> Option<usize> {
    let calm = |r: &Row| matches!(r, Row::Entry(e) if !e.needs_you());
    let typed = !parse_query(raw_query).1.is_empty();
    rows.iter().position(calm).filter(|_| !typed).or_else(|| first_selectable(rows))
}

/// Moves the selection `delta` entries (±1 for the arrows, ±a page), stepping over headings and
/// clamping at both ends: never wrapping, never landing on a heading.
pub fn move_selection(rows: &[Row], selected: Option<usize>, delta: isize) -> Option<usize> {
    let is_entry = |i: &usize| matches!(rows[*i], Row::Entry(_));
    let entries: Vec<usize> = (0..rows.len()).filter(is_entry).collect();
    let last = entries.len().checked_sub(1)?;
    let at = entries.iter().position(|&i| Some(i) == selected).unwrap_or(0);
    let to = at.saturating_add_signed(delta).min(last);
    Some(entries[to])
}

/// `key` at the front of the recent-use list, once, capped at [`MRU_MAX`].
pub fn push_mru(mru: &[String], key: &str) -> Vec<String> {
    let rest = mru.iter().filter(|k| *k != key).cloned();
    std::iter::once(key.to_string()).chain(rest).take(MRU_MAX).collect()
}

/// Electron's `fuzzyFilter`: the items whose key holds the query as a subsequence (ignoring
/// case), best first: the tighter and the earlier the match, the better. An empty query keeps
/// everything in its order.
pub fn fuzzy_filter<T>(items: Vec<T>, query: &str, key: impl Fn(&T) -> String) -> Vec<T> {
    let q = query.trim_matches(js_space);
    if q.is_empty() {
        return items;
    }
    let mut scored: Vec<(i64, T)> =
        items.into_iter().filter_map(|item| Some((score(&key(&item), q)?, item))).collect();
    // Stable, as JavaScript's sort: equal scores keep their order.
    scored.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
    scored.into_iter().map(|(_, item)| item).collect()
}

/// `None` when `needle` is no subsequence of `haystack`; else `1000 - span * 2 - first`, positions
/// in UTF-16 units as JavaScript counts them. It can go negative for a long haystack and still be
/// a match.
fn score(haystack: &str, needle: &str) -> Option<i64> {
    let h: Vec<u16> = haystack.to_lowercase().encode_utf16().collect();
    let mut from = 0;
    let mut first = None;
    let mut last = 0;
    for unit in needle.to_lowercase().encode_utf16() {
        let found = from + h[from..].iter().position(|&u| u == unit)?;
        first.get_or_insert(found);
        last = found;
        from = found + 1;
    }
    let Some(first) = first else { return Some(0) };
    let span = (last - first + 1) as i64;
    Some(1000 - span * 2 - first as i64)
}

/// A feature behind a flag: flagged off, its action is not offered at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Sftp,
    AgentOffice,
    BrowserPane,
    AgentPane,
    PortForwards,
    SmokeChecks,
    Customise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Needs {
    Nothing,
    /// A tab to act on.
    Tab,
    /// A split the active pane sits in.
    Flip,
    /// A closed tab to reopen.
    ClosedTab,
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
pub static ACTIONS: [ActionDef; 24] = [
    act("new-tab", "New tab", "", Needs::Nothing, None),
    act("close-tab", "Close tab", "", Needs::Tab, None),
    act("reopen-tab", "Reopen closed tab", "", Needs::ClosedTab, None),
    act("split-row", "Split right", "side by side vertical", Needs::Tab, None),
    act("split-col", "Split down", "top / bottom horizontal", Needs::Tab, None),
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
    act(
        "agent-pane",
        "Agent pane",
        "acp agent client protocol opencode gemini codex claude chat",
        Needs::Tab,
        Some(Flag::AgentPane),
    ),
    act("find", "Find", "search in terminal", Needs::Tab, None),
    act("sidebar", "Toggle sidebar", "", Needs::Nothing, None),
    act("side-panel", "Memory & Files", "toggle side right panel", Needs::Nothing, None),
    act("memory", "Memory panel", "claude notes side panel", Needs::Nothing, None),
    act("files", "Files panel", "editor side panel", Needs::Nothing, None),
    act("settings", "Settings", "preferences options", Needs::Nothing, None),
    act(
        "customise",
        "Customise\u{2026}",
        "customize theme layout mod look colours colors describe agent",
        Needs::Nothing,
        Some(Flag::Customise),
    ),
    act("home", "Home", "start screen workspaces", Needs::Nothing, None),
    act(
        "sftp",
        "SFTP browser",
        "transfer upload download ssh files",
        Needs::Nothing,
        Some(Flag::Sftp),
    ),
    act("office", "Office", "agents overview", Needs::Nothing, Some(Flag::AgentOffice)),
    act("activity", "Activity", "agents log what happened", Needs::Nothing, None),
    act(
        "port-forwards",
        "Port forwards",
        "tunnel ssh forwarding socks",
        Needs::Nothing,
        Some(Flag::PortForwards),
    ),
    act("smoke-tests", "Smoke tests", "checks list", Needs::Nothing, Some(Flag::SmokeChecks)),
];

/// What decides which actions are worth offering.
pub struct ActionState {
    /// The flags that are on.
    pub flags: Vec<Flag>,
    /// An active tab for tab and pane actions to act on.
    pub has_tab: bool,
    /// The active pane sits in a split that can be flipped.
    pub can_flip: bool,
    /// A closed tab to reopen.
    pub has_closed_tab: bool,
}

/// The actions worth offering now, in [`ACTIONS`] order. A flagged-off feature is absent: the
/// picker must not become a way into something a build hides.
pub fn available_actions(s: &ActionState) -> Vec<&'static ActionDef> {
    let allowed = |a: &ActionDef| match a.needs {
        Needs::Nothing => true,
        Needs::Tab => s.has_tab,
        Needs::Flip => s.has_tab && s.can_flip,
        Needs::ClosedTab => s.has_closed_tab,
    };
    let flag_on = |a: &ActionDef| a.flag.is_none_or(|f| s.flags.contains(&f));
    ACTIONS.iter().filter(|a| flag_on(a) && allowed(a)).collect()
}

/// What a mod can run by name (#1053), `(name, label)`: every action Ctrl+K has in this build,
/// then each chord's action it does not have, in Settings' order. Bring to front is left out: the
/// system holds its key, no window does. A name is the keybinding's id where there is one.
pub fn mod_actions(flags: &[Flag], mac: bool) -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<_> = ACTIONS
        .iter()
        .filter(|a| a.flag.is_none_or(|f| flags.contains(&f)))
        .map(|a| (a.id, a.name))
        .collect();
    for d in crate::keybindings::actions_for(mac, false) {
        if !out.iter().any(|(id, _)| *id == d.id) {
            out.push((d.id, d.name));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, name: &str, root: &str, at: f64) -> Workspace {
        let (id, name, root_cwd) = (id.into(), name.into(), root.into());
        Workspace { id, name, root_cwd, last_opened_at: at, hidden: false }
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
        workspaces: Vec<Workspace>,
        links: HashMap<String, String>,
        profiles: Vec<SshProfile>,
        groups: Vec<SshGroup>,
        hosts: Vec<String>,
        panes: Vec<OpenPane>,
    }

    fn fixture() -> Fixture {
        let favorite = Favorite { label: "manifold".into(), path: "/code/manifold".into() };
        Fixture {
            favorites: vec![favorite],
            recents: ["/code/api", "/code/manifold", "/tmp/scratch"].map(String::from).to_vec(),
            workspaces: vec![
                ws("w1", "Backend", "/code/api", 100.0),
                ws("w2", "Website", "/code/site", 300.0),
            ],
            links: HashMap::new(),
            profiles: vec![
                profile("p1", "core-sw01", "core-sw01.lan", Some("root"), Some(2222)),
                profile("p2", "edge-fw", "edge.lan", None, None),
            ],
            groups: vec![SshGroup { name: "Datacenter".into(), member_ids: vec!["p1".into()] }],
            hosts: vec!["bastion".into()],
            panes: Vec::new(),
        }
    }

    const BLOCKED: u32 = 0xff8800;

    fn pane(id: PaneId, name: &str, status: &str, blocked: bool) -> OpenPane {
        let (name, tab, folder) = (name.into(), "Backend".into(), "api".into());
        let needs_you = blocked.then_some(BLOCKED);
        OpenPane { id, name, tab, folder, status: status.into(), needs_you }
    }

    impl Fixture {
        fn entries(&self) -> Vec<Entry> {
            let actions: Vec<&'static ActionDef> = ACTIONS.iter().collect();
            build_entries(&Sources {
                favorites: &self.favorites,
                recents: &self.recents,
                workspaces: &self.workspaces,
                path_links: &self.links,
                ssh_profiles: &self.profiles,
                ssh_groups: &self.groups,
                config_hosts: &self.hosts,
                actions: &actions,
                panes: &self.panes,
            })
        }
    }

    fn kind(e: &Entry) -> &'static str {
        match e.target {
            Target::Folder { .. } => "folder",
            Target::Workspace { .. } => "workspace",
            Target::Ssh { .. } => "ssh",
            Target::Action { .. }
            | Target::Layout { .. }
            | Target::Duplicate { .. }
            | Target::BlockPane { .. } => "action",
            Target::Pane { .. } => "pane",
        }
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        let line = |r: &Row| match r {
            Row::Heading(title) => format!("# {title}"),
            Row::Entry(e) => format!("{}:{}", kind(e), e.label),
        };
        rows.iter().map(line).collect()
    }

    fn entries_of(rows: &[Row]) -> Vec<Entry> {
        let entry = |r: &Row| match r {
            Row::Entry(e) => Some(e.clone()),
            Row::Heading(_) => None,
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
        assert_eq!(kinds, HashSet::from(["action", "folder", "ssh", "workspace"]));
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
        let want = [("/code/manifold", true), ("/code/api", false), ("/tmp/scratch", false)];
        assert_eq!(folders, want.map(|(p, f)| (p.to_string(), f)));
    }

    #[test]
    fn a_workspace_without_an_id_or_with_one_listed_already_has_no_row() {
        let mut f = fixture();
        f.workspaces.push(ws("w1", "Backend copy", "/code/api", 50.0));
        f.workspaces.push(ws("", "No id", "/code/none", 400.0));
        let entries = f.entries();
        let keys: Vec<&str> =
            entries.iter().filter(|e| kind(e) == "workspace").map(|e| &*e.key).collect();
        assert_eq!(keys, ["ws:w2", "ws:w1"]);
        assert_eq!(labelled(&entries, "Backend").key, "ws:w1");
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
    fn a_hidden_workspace_is_listed_and_found() {
        let mut f = fixture();
        f.workspaces.push(Workspace { hidden: true, ..ws("w3", "Parked", "/code/old", 200.0) });
        let entries = f.entries();
        let names: Vec<&str> =
            entries.iter().filter(|e| kind(e) == "workspace").map(|e| &*e.label).collect();
        assert_eq!(names, ["Website", "Parked", "Backend"]);
        let parked = labelled(&entries, "Parked");
        assert_eq!(parked.detail, "hidden · /code/old");
        assert_eq!(parked.key, "ws:w3");
        assert!(shape(&rows(&entries, "", &[])).contains(&"workspace:Parked".to_string()));
        assert_eq!(shape(&rows(&entries, "parked", &[])), ["# Workspaces", "workspace:Parked"]);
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

    /// #1219: the folder a workspace opens on this device, not the synced one.
    #[test]
    fn a_workspace_row_names_its_folder_here() {
        let mut f = fixture();
        f.links.insert("workspace:w1".into(), "D:/local/api".into());
        let entries = f.entries();
        let backend = labelled(&entries, "Backend");
        assert_eq!((backend.detail.as_str(), backend.key.as_str()), ("D:/local/api", "ws:w1"));
        assert_eq!(labelled(&entries, "Website").detail, "/code/site");
        let mut f = fixture();
        f.links.insert("favorite:w1".into(), "D:/nope".into());
        assert_eq!(labelled(&f.entries(), "Backend").detail, "/code/api");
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
    fn an_empty_query_lists_favorites_workspaces_ssh_folders_and_no_actions() {
        let want = [
            "# Favorites",
            "folder:manifold",
            "# Workspaces",
            "workspace:Website",
            "workspace:Backend",
            "# SSH",
            "ssh:core-sw01",
            "ssh:edge-fw",
            "ssh:bastion",
            "# Folders",
            "folder:api",
            "folder:scratch",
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
            "workspace:Backend",
            "# Favorites",
            "folder:manifold",
            "# Workspaces",
            "workspace:Website",
            "# SSH",
            "ssh:core-sw01",
            "ssh:bastion",
            "# Folders",
            "folder:api",
            "folder:scratch",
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
        assert!(!shown.contains(&"# SSH".to_string()));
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
        let ssh = ["# SSH", "ssh:core-sw01", "ssh:edge-fw", "ssh:bastion"];
        assert_eq!(shape(&rows(&entries, "@", &[])), ssh);
        // A bare word is also offered as an ad-hoc host, after the real hits.
        let edge = ["# SSH", "ssh:edge-fw", "ssh:Connect to edge"];
        assert_eq!(shape(&rows(&entries, "@edge", &[])), edge);
        assert_eq!(shape(&rows(&entries, "@datacenter", &[]))[..2], ["# SSH", "ssh:core-sw01"]);
        assert!(entries_of(&rows(&entries, ">manifold", &[])).iter().all(|e| kind(e) == "action"));
        assert!(entries_of(&rows(&entries, "@settings", &[])).iter().all(|e| kind(e) == "ssh"));
    }

    /// The selection stays off a blocked pane until the user asks for one (#276): by the arrows,
    /// or by typing.
    #[test]
    fn the_selection_starts_past_a_blocked_pane() {
        let mut f = fixture();
        // Named so that no action matches what is typed for it ("Agent" would find "Agent pane").
        f.panes = vec![pane(2, "Reviewer", "Needs approval", true)];
        let entries = f.entries();
        let list = rows(&entries, "", &mru(&["ws:w1"]));
        let start = start_selection(&list, "").unwrap();
        assert_eq!(start, 3, "{list:?}");
        assert_eq!(move_selection(&list, Some(start), -1), Some(1));
        let typed = rows(&entries, "reviewer", &[]);
        let at = start_selection(&typed, "reviewer").unwrap();
        assert!(matches!(&typed[at], Row::Entry(e) if e.label == "Reviewer"));
        // Nothing else to start on.
        let alone = vec![Row::Heading(NEEDS_YOU), typed[at].clone()];
        assert_eq!(start_selection(&alone, ""), Some(1));
        assert_eq!(start_selection(&[], ""), None);
    }

    /// A blocked pane leads the list with nothing typed (#276). With none blocked the list opens
    /// as it always did, the panes last.
    #[test]
    fn a_pane_that_needs_you_leads_the_empty_list() {
        let mut f = fixture();
        f.panes = vec![pane(1, "Quiet", "", false), pane(2, "Agent", "Needs approval", true)];
        let shown = shape(&rows(&f.entries(), "", &mru(&["ws:w1"])));
        assert_eq!(shown[..4], ["# Needs you", "pane:Agent", "# Recent", "workspace:Backend"]);
        assert_eq!(shown[shown.len() - 2..], ["# Panes", "pane:Quiet"]);
        f.panes.remove(1);
        let shown = shape(&rows(&f.entries(), "", &mru(&["ws:w1"])));
        assert_eq!(shown[0], "# Recent");
        assert_eq!(shown[shown.len() - 2..], ["# Panes", "pane:Quiet"]);
    }

    /// A blocked pane says so on its row (#373), once, and the word still finds it.
    #[test]
    fn a_blocked_pane_shows_its_state_as_a_badge() {
        let mut f = fixture();
        f.panes =
            vec![pane(1, "Quiet", "Done", false), pane(2, "Reviewer", "Needs approval", true)];
        let entries = f.entries();
        let quiet = labelled(&entries, "Quiet");
        assert_eq!((quiet.detail.as_str(), quiet.badge.clone()), ("Done · Backend · api", None));
        let blocked = labelled(&entries, "Reviewer");
        assert_eq!(blocked.detail, "Backend · api");
        assert_eq!(blocked.badge, Some(("Needs approval".to_owned(), BLOCKED)));
        let hits = entries_of(&rows(&entries, "approval", &[]));
        let panes: Vec<&Entry> = hits.iter().filter(|e| kind(e) == "pane").collect();
        assert_eq!(panes[0].label, "Reviewer");
    }

    #[test]
    fn panes_are_found_by_name_tab_folder_and_status_the_blocked_first() {
        let mut f = fixture();
        f.panes =
            vec![pane(1, "worker a", "Done", false), pane(2, "worker b", "Needs input", true)];
        let entries = f.entries();
        for query in ["worker", "worker Backend", "api", "input", "input api", "needs you"] {
            let hits = entries_of(&rows(&entries, query, &[]));
            let panes: Vec<&Entry> = hits.iter().filter(|e| kind(e) == "pane").collect();
            assert_eq!(panes[0].label, "worker b", "{query}");
        }
        let hit = entries_of(&rows(&entries, "done", &[]));
        assert_eq!(hit[0].detail, "Done · Backend · api");
        assert!(entries_of(&rows(&entries, "@", &[])).iter().all(|e| kind(e) == "ssh"));
        assert!(entries_of(&rows(&entries, ">", &[])).iter().all(|e| kind(e) == "action"));
    }

    #[test]
    fn a_query_reaches_every_kind_best_section_first() {
        let entries = fixture().entries();
        let mut headings: Vec<String> =
            shape(&rows(&entries, "e", &[])).into_iter().filter(|s| s.starts_with("# ")).collect();
        headings.sort();
        assert_eq!(headings, ["# Actions", "# Folders", "# SSH", "# Workspaces"]);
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
        finds("toggle side panel", "Memory & Files");
        finds("find in terminal", "Find");
        assert_eq!(shape(&rows(&entries, "manifold", &[]))[0], "# Folders");
        assert!(shape(&rows(&entries, "settings", &[])).contains(&"action:Settings".to_string()));
        assert!(rows(&entries, "zzzzqqq", &[]).is_empty());
    }

    #[test]
    fn the_keyboard_skips_headings_and_clamps() {
        let shown = rows(&fixture().entries(), "", &[]);
        let at: Vec<usize> =
            (0..shown.len()).filter(|&i| matches!(shown[i], Row::Entry(_))).collect();
        let last = *at.last().unwrap();
        assert_eq!(first_selectable(&shown), Some(1));
        assert_eq!(first_selectable(&[]), None);
        // Row 1 is the favorite, row 2 the Workspaces heading, row 3 the first workspace.
        assert_eq!(move_selection(&shown, Some(1), 1), Some(3));
        assert_eq!(move_selection(&shown, Some(3), -1), Some(1));
        assert_eq!(move_selection(&shown, Some(1), -1), Some(1));
        assert_eq!(move_selection(&shown, Some(last), 1), Some(last));
        assert_eq!(move_selection(&shown, Some(1), 3), Some(at[3]));
        assert_eq!(move_selection(&shown, Some(1), 100), Some(last));
        assert_eq!(move_selection(&shown, Some(last), -100), Some(1));
        assert_eq!(move_selection(&shown, None, 1), Some(at[1]));
        // From a heading or a stale index: counted from the first entry.
        assert_eq!(move_selection(&shown, Some(0), 1), Some(at[1]));
        assert_eq!(move_selection(&shown, Some(999), 1), Some(at[1]));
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
        let want = ["# SSH", "ssh:Connect to root@core-sw02", "ssh:core-sw01"];
        assert_eq!(shape(&shown), want);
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
        assert_eq!(shape(&rows(&entries, "@newbox", &[])), ["# SSH", "ssh:Connect to newbox"]);
        let edge = ["# SSH", "ssh:edge-fw", "ssh:Connect to edge"];
        assert_eq!(shape(&rows(&entries, "@edge", &[])), edge);
        assert_eq!(shape(&rows(&entries, "@bastion", &[])), ["# SSH", "ssh:bastion"]);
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
        let items = vec!["Manifold", "my-project", "notes", "media-server"];
        let key = |s: &&str| s.to_string();
        assert_eq!(fuzzy_filter(items.clone(), "   ", key), items);
        assert_eq!(fuzzy_filter(items.clone(), "mp", key), ["my-project"]);
        assert!(fuzzy_filter(items, "MAN", key).contains(&"Manifold"));
        assert_eq!(fuzzy_filter(vec!["abxxxc", "abc"], "abc", key)[0], "abc");
        // Positions in UTF-16 units: the emoji counts two, so "xabc" starts earlier.
        let emoji = vec!["\u{1F600}abc", "xabc"];
        assert_eq!(fuzzy_filter(emoji, "abc", key), ["xabc", "\u{1F600}abc"]);
    }

    /// #161: a real match on a long key can score below zero and is still a match.
    #[test]
    fn fuzzy_keeps_a_long_match_with_a_negative_score() {
        let key = format!("label {}manifold", "z".repeat(600));
        let kept = fuzzy_filter(vec![key.clone()], "label manifold", |s: &String| s.clone());
        assert_eq!(kept, [key]);
    }

    #[test]
    fn label_from_cwd_takes_the_last_segment() {
        assert_eq!(label_from_cwd("/a/b/proj"), "proj");
        assert_eq!(label_from_cwd("C:\\x\\y\\"), "y");
        assert_eq!(label_from_cwd(""), "session");
        assert_eq!(label_from_cwd("/"), "session");
    }

    fn state(flags: &[Flag]) -> ActionState {
        ActionState { flags: flags.to_vec(), has_tab: true, can_flip: true, has_closed_tab: true }
    }

    fn ids(s: &ActionState) -> Vec<&'static str> {
        available_actions(s).iter().map(|a| a.id).collect()
    }

    const ALL_FLAGS: [Flag; 7] = [
        Flag::Sftp,
        Flag::AgentOffice,
        Flag::BrowserPane,
        Flag::AgentPane,
        Flag::PortForwards,
        Flag::SmokeChecks,
        Flag::Customise,
    ];

    #[test]
    fn action_ids_are_unique_and_all_are_offered_when_allowed() {
        let all: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        assert_eq!(ids(&state(&ALL_FLAGS)), all);
    }

    #[test]
    fn a_flag_gates_exactly_its_own_action() {
        let off = ids(&state(&[]));
        let flagged = [
            "sftp",
            "office",
            "browser-pane",
            "agent-pane",
            "port-forwards",
            "smoke-tests",
            "customise",
        ];
        for id in flagged {
            assert!(!off.contains(&id), "{id}");
        }
        assert_eq!(off.len(), ACTIONS.len() - flagged.len());
        let gated = [
            (Flag::Sftp, "sftp"),
            (Flag::AgentOffice, "office"),
            (Flag::BrowserPane, "browser-pane"),
            (Flag::AgentPane, "agent-pane"),
            (Flag::PortForwards, "port-forwards"),
            (Flag::SmokeChecks, "smoke-tests"),
            (Flag::Customise, "customise"),
        ];
        for (flag, id) in gated {
            let others: Vec<Flag> = ALL_FLAGS.into_iter().filter(|f| *f != flag).collect();
            let got = ids(&state(&others));
            assert!(!got.contains(&id), "{id}");
            assert_eq!(got.len(), ACTIONS.len() - 1);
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
            "flip-split",
            "browser-pane",
            "agent-pane",
        ];
        for id in tab_only {
            assert!(!no_tab.contains(&id), "{id}");
        }
        for id in ["new-tab", "home", "settings", "sidebar", "side-panel", "memory", "files"] {
            assert!(no_tab.contains(&id), "{id}");
        }
        let no_flip = ids(&ActionState { can_flip: false, ..state(&ALL_FLAGS) });
        assert!(!no_flip.contains(&"flip-split"));
        let nothing_closed = ids(&ActionState { has_closed_tab: false, ..state(&ALL_FLAGS) });
        assert!(!nothing_closed.contains(&"reopen-tab"));
    }

    /// #1024: Duplicate layout for the one that shows, and one Duplicate per mod.
    #[test]
    fn duplicates_are_listed_with_the_actions() {
        let mods = [("manifold-clock".to_owned(), "Clock".to_owned())];
        let entries = duplicate_entries("IDE", &mods);
        assert_eq!(entries[0].target, Target::Duplicate { mod_id: None });
        assert_eq!(entries[0].detail, "IDE");
        let clock = Target::Duplicate { mod_id: Some("manifold-clock".into()) };
        assert_eq!(entries[1].target, clock);
        assert_eq!(
            shape(&rows(&entries, ">clone", &[])),
            ["# Actions", "action:Duplicate layout", "action:Duplicate mod: Clock"]
        );
    }

    /// #940: each layout is an entry among the actions, `Layout: <name>`.
    #[test]
    fn layouts_are_listed_with_the_actions() {
        let layouts =
            [(None, "Default".to_owned()), (Some("focus".to_owned()), "Focus".to_owned())];
        let entries = layout_entries(&layouts);
        assert_eq!(entries[1].target, Target::Layout { id: Some("focus".into()) });
        assert_ne!(entries[0].key, entries[1].key);
        assert_eq!(shape(&rows(&entries, ">focus", &[])), ["# Actions", "action:Layout: Focus"]);
        assert_eq!(shape(&rows(&entries, "arrange", &[])).len(), 3, "its keywords find it");
    }

    /// #940: a block opens as a pane from the picker, `Open <block> as a pane`.
    #[test]
    fn blocks_open_as_panes_from_the_actions() {
        let blocks = [("office".to_owned(), "Office".to_owned())];
        let entries = block_pane_entries(&blocks);
        assert_eq!(entries[0].target, Target::BlockPane { block: "office".into() });
        let found = shape(&rows(&entries, ">office", &[]));
        assert_eq!(found, ["# Actions", "action:Open Office as a pane"]);
    }

    #[test]
    fn a_mod_gets_ctrl_k_s_actions_and_every_chord_s_once() {
        let all = mod_actions(&[Flag::Sftp], false);
        let names: Vec<_> = all.iter().map(|(n, _)| *n).collect();
        let once = names.iter().collect::<HashSet<_>>();
        assert_eq!(once.len(), names.len(), "{names:?}");
        assert!(names.contains(&"sftp") && !names.contains(&"office"), "a flag off hides it");
        assert!(names.contains(&"focus-left") && names.contains(&"next-layout"));
        assert!(!names.contains(&"bring-to-front"), "the system holds its key");
        assert!(all.contains(&("split-row", "Split right")));
        let mac: Vec<_> = mod_actions(&[], true).into_iter().map(|(n, _)| n).collect();
        assert!(!mac.contains(&"copy"), "the Edit menu's on macOS");
    }
}
