//! What the picker finds beside its own list once something is typed: files of the folder in front, by
//! their names, and earlier conversations, by their titles. Both are read off the UI's thread, when
//! they are looked for the first time. What comes late takes its place in the list; the mark is on
//! the best answer, or stays on the row the user moved it to.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Subscription, Task, WeakEntity};
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::file_find::{Hits, Names, Query};
use trunkr_core::picker::{Entry, Row, Target, parse_query, rows, start_selection};
use trunkr_core::picker_found::{self, Rest, add_rest, files_for, wants_talks};
use trunkr_core::sftp::visible_name;
use trunkr_git::service::Disk;
use trunkr_pulse::earlier::{Home, Talk};

use super::{For, Picker};
use crate::file_lists::{Folder, lists};
use crate::workspace::Workspace;
use crate::workspace::earlier::{read_all, talk_entry};

/// Up to so many names are looked through at each letter while the window waits.
const AT_ONCE: usize = 20_000;
/// How many of the files opened last stand under `/` alone, and how many others.
const LATELY: usize = 8;
const NEAREST: usize = 40;
/// How many conversations are read, the newest first. Their own list has them all.
const TALKS: usize = 1_000;

/// Where the picker finds more.
pub(crate) struct Places {
    /// The Files key of the folder in front.
    pub folder: Option<String>,
    /// The web pages and the documents that are open.
    pub open: Vec<Entry>,
    /// Where the agents keep their conversations.
    pub homes: Vec<Home>,
    pub ws: WeakEntity<Workspace>,
}

/// Where Files is, as its key and as a folder.
struct Here {
    key: String,
    folder: Folder,
}

#[derive(Default)]
pub(super) struct Found {
    here: Option<Here>,
    homes: Vec<Home>,
    ws: Option<WeakEntity<Workspace>>,
    /// The files that answer what is typed.
    hits: Hits,
    typed: Option<Query>,
    finding: Option<Task<()>>,
    /// The names were asked for.
    looked: bool,
    _lists: Option<Subscription>,
    /// The conversations, by their entry's key, and their entries, the newest first.
    talks: HashMap<String, (Talk, bool)>,
    talk_entries: Vec<Entry>,
    reading: Option<Task<()>>,
}

impl Found {
    /// The files and the conversations among which the list is looked for.
    fn entries(&self, query: &str) -> Vec<Entry> {
        let mut all = Vec::new();
        if let Some(here) = &self.here {
            let entry = |hit| picker_found::file(&here.key, hit, self.typed.as_ref());
            all.extend(self.hits.best.iter().map(entry));
        }
        if wants_talks(query) {
            all.extend(self.talk_entries.iter().cloned());
        }
        all
    }

    fn rest(&self) -> Rest {
        Rest {
            files: self.hits.all - self.hits.best.len(),
            in_files: self.here.is_some(),
            in_talks: !self.homes.is_empty(),
        }
    }

    /// Whether something is still to come.
    pub(super) fn still_looks(&self, cx: &App) -> bool {
        let reads = |here: &Here| {
            let lists = crate::file_lists::try_lists(cx);
            lists.is_some_and(|lists| lists.read(cx).is_reading(&here.folder))
        };
        let runs = |task: &Option<Task<()>>| task.as_ref().is_some_and(|task| !task.is_ready());
        self.here.as_ref().is_some_and(reads) || runs(&self.finding) || runs(&self.reading)
    }

    /// The conversation an entry stands for.
    pub(super) fn talk(&self, key: &str) -> Option<(Talk, bool)> {
        self.talks.get(key).cloned()
    }

    /// The keys of the files opened last, for what `/` alone lists. The one that is `open` is none to
    /// go back to.
    fn lately(&self, open: Option<&Entry>, cx: &mut App) -> Vec<String> {
        let Some(here) = &self.here else { return Vec::new() };
        let recent = lists(cx).read(cx).recent(&here.folder);
        let others = recent.iter().filter(|path| !open.is_some_and(|doc| is_open(path, doc)));
        others.map(|path| picker_found::file_key(&here.key, path)).collect()
    }
}

impl Picker {
    /// Told once where else to look.
    pub(crate) fn finds_in(&mut self, places: Places, cx: &mut Context<Self>) {
        let here = places.folder.and_then(|key| {
            let folder = Folder::of(&key, cx).filter(|folder| !folder.is_vast())?;
            folder.is_there(cx).then_some(Here { key, folder })
        });
        let lists = here.as_ref().map(|here| {
            let lists = lists(cx);
            // The first time in a folder here, so that its names are there with the first letters typed.
            if here.folder.disk == Disk::Here {
                lists.update(cx, |lists, cx| lists.look_first(&here.folder, cx));
            }
            cx.observe(&lists, |this, _, cx| {
                let query = this.query(cx);
                this.look_for_files(&query, cx);
                this.come(cx);
            })
        });
        self.entries.extend(places.open);
        let (homes, ws) = (places.homes, Some(places.ws));
        self.found = Found { here, homes, ws, _lists: lists, ..Found::default() };
        self.refilter(cx);
    }

    /// Looks for what is typed among the files and the conversations.
    pub(super) fn look(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.what != For::Everything {
            return;
        }
        self.look_for_files(query, cx);
        if wants_talks(query) {
            self.read_talks(cx);
        }
    }

    fn look_for_files(&mut self, query: &str, cx: &mut Context<Self>) {
        self.found.finding = None;
        let most = files_for(query);
        let folder = self.found.here.as_ref().map(|here| here.folder.clone());
        let Some(folder) = folder.filter(|_| most > 0) else {
            (self.found.hits, self.found.typed) = Default::default();
            return;
        };
        let lists = lists(cx);
        // Once while the picker is up.
        if !std::mem::replace(&mut self.found.looked, true) {
            lists.update(cx, |lists, cx| lists.look(&folder, cx));
        }
        let (names, recent) = {
            let lists = lists.read(cx);
            (lists.names(&folder), lists.recent(&folder))
        };
        self.found.typed = Query::read(parse_query(query).1, &folder.path);
        let Some(names) = names else {
            self.found.hits = Hits::default();
            return;
        };
        let Some(typed) = self.found.typed.clone() else {
            self.found.hits = nearest(&names, &recent);
            return;
        };
        if names.len() <= AT_ONCE {
            self.found.hits = names.find(&typed, most, &recent);
            return;
        }
        self.found.hits = self.found.hits.narrowed(&typed);
        self.found.finding = Some(cx.spawn(async move |this, cx| {
            let find = async move { names.find(&typed, most, &recent) };
            let hits = cx.background_spawn(find).await;
            let _ = this.update(cx, |this, cx| {
                this.found.hits = hits;
                this.come(cx);
            });
        }));
    }

    fn read_talks(&mut self, cx: &mut Context<Self>) {
        if self.found.reading.is_some() || self.found.homes.is_empty() {
            return;
        }
        let homes = self.found.homes.clone();
        self.found.reading = Some(cx.spawn(async move |this, cx| {
            let take = |talks: Vec<(Talk, bool)>, cx: &mut gpui::AsyncApp| {
                let took = this.update(cx, |this, cx| {
                    let ws = this.found.ws.as_ref().and_then(|ws| ws.upgrade());
                    let Some(ws) = ws else { return };
                    for (talk, there) in talks {
                        // One that is open here is among the panes.
                        let entry = talk_entry(&talk, there, ws.read(cx));
                        let Some(entry) = entry else { continue };
                        self::known(&mut this.found, entry, (talk, there));
                    }
                    this.come(cx);
                });
                took.is_ok()
            };
            read_all(homes, None, TALKS, cx, take).await;
        }));
    }

    /// The rows of what is typed, with all that was found.
    pub(super) fn rows_of(&mut self, query: &str, cx: &mut Context<Self>) -> Vec<Row> {
        let mut all = self.entries.clone();
        if self.what != For::Everything {
            return rows(&all, query, &self.mru);
        }
        all.extend(crate::workspace::found_settings(query, cx));
        all.extend(crate::workspace::found_pages(query, &self.projects, cx));
        all.extend(self.found.entries(query));
        let mut rows = match files_for(query) {
            picker_found::FILES_ALONE => {
                let open = all.iter().find(|entry| is_doc(entry));
                rows(&all, query, &self.found.lately(open, cx))
            }
            _ => {
                without_twins(&mut all);
                rows(&all, query, &self.mru)
            }
        };
        shorten(&mut rows);
        add_rest(&mut rows, query, self.found.rest());
        rows
    }

    /// Something was found later than what shows. Where the user moved the mark to a row, it stays on
    /// that.
    fn come(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let marked = self.selected.and_then(|at| self.rows.get(at));
        let key =
            marked.filter(|_| self.navigated).and_then(Row::entry).map(|entry| entry.key.clone());
        self.rows = self.rows_of(&query, cx);
        let is = |row: &Row| row.entry().is_some_and(|entry| Some(&entry.key) == key.as_ref());
        let at = self.rows.iter().position(is);
        self.select(at.or_else(|| start_selection(&self.rows, &query)), cx);
    }
}

fn known(found: &mut Found, entry: Entry, talk: (Talk, bool)) {
    if found.talks.insert(entry.key.clone(), talk).is_none() {
        found.talk_entries.push(entry);
    }
}

/// What there is to see before a letter is typed: the files opened last, then those that lie nearest.
fn nearest(names: &Arc<Names>, recent: &[String]) -> Hits {
    let mut near = names.nearest(NEAREST);
    let wanted: HashSet<&str> = recent.iter().map(String::as_str).collect();
    // What is gone meanwhile is none of them.
    let there: HashSet<&str> = names.paths().filter(|path| wanted.contains(path)).collect();
    let mut lately = recent.iter().filter(|path| there.contains(path.as_str())).take(LATELY);
    let hit = |path: &String| trunkr_core::file_find::Hit {
        path: path.clone(),
        fit: trunkr_core::picker::Fit::Row,
    };
    let mut best: Vec<_> = lately.by_ref().map(hit).collect();
    near.best.retain(|near| !best.iter().any(|hit| hit.path == near.path));
    best.extend(near.best);
    // Not all is to be listed: it is typed for.
    Hits { all: best.len(), best }
}

/// Whether `entry` is the open file.
fn is_doc(entry: &Entry) -> bool {
    matches!(entry.target, Target::Document { kind: DocKind::File, .. })
}

/// Whether the file at `path` is the open one, `doc`.
fn is_open(path: &str, doc: &Entry) -> bool {
    visible_name(path) == doc.detail
}

/// The file that is open is one row: the document, or with a line typed behind its name the file.
fn without_twins(all: &mut Vec<Entry>) {
    let Some(doc) = all.iter().position(is_doc) else { return };
    let open = |e: &Entry| match &e.target {
        Target::File { path, line, .. } if is_open(path, &all[doc]) => Some(*line),
        _ => None,
    };
    match all.iter().enumerate().find_map(|(at, entry)| Some((at, open(entry)?))) {
        Some((_, Some(_))) => drop(all.remove(doc)),
        Some((file, None)) => drop(all.remove(file)),
        None => {}
    }
}

/// Only the first conversations stand in the list: their own has the others.
fn shorten(rows: &mut Vec<Row>) {
    let mut talks = 0;
    rows.retain(|row| {
        let is = row.entry().is_some_and(|entry| matches!(entry.target, Target::Talk { .. }));
        talks += usize::from(is);
        !is || talks <= picker_found::TALKS
    });
}
