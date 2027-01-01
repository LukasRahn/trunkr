//! Which page of a conversation is which version of which, by where it stands: its chat shows the
//! newest one whole and the ones before as a line. Told from the conversation alone, so it is known
//! before the list of all pages ([`crate::pages`]) is, and without it.

use std::collections::HashMap;

use crate::model::{Kind, Thread};
use crate::page;
use crate::pages::{Told, key_of, written_in};

/// The pages of a conversation whose answers have ended, in its order.
#[derive(Default)]
pub struct Versions {
    /// Entries up to this one were looked at.
    upto: u64,
    all: Vec<Stand>,
}

struct Stand {
    entry: u64,
    block: usize,
    told: Told,
    /// What makes it the same page as another; `None`: it has no title, and is no other's version.
    of: Option<(String, usize)>,
}

/// One version of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The name of its file.
    pub file: String,
    /// Which one it is, from 1, and how many there are.
    pub number: usize,
    pub all: usize,
    /// Where the newest one stands, for each other: its entry and its block.
    pub newest: Option<(u64, usize)>,
}

impl Versions {
    /// Looks at what has ended in `thread` since the last time. The entries with pages that are the
    /// newest version no more.
    pub fn follow(&mut self, thread: &Thread) -> Vec<u64> {
        let entries = thread.entries();
        let known = self.all.len();
        if entries.last().is_none_or(|last| last.id < self.upto) {
            // Another conversation, whose entries are counted anew.
            *self = Versions::default();
        }
        let known = known.min(self.all.len());
        for entry in &entries[entries.partition_point(|entry| entry.id <= self.upto)..] {
            if let Kind::Text { text, open } = &entry.kind {
                if *open {
                    break;
                }
                self.all.extend(written_in(text, entry.at).into_iter().map(|page| Stand {
                    entry: entry.id,
                    block: page.block,
                    told: page.told(),
                    of: (page.title != page::UNTITLED).then(|| (key_of(&page.title), page.nth)),
                }));
            }
            self.upto = entry.id;
        }
        let new = &self.all[known..];
        let again = |one: &&Stand| one.of.is_some() && new.iter().any(|new| new.of == one.of);
        let mut before: Vec<u64> =
            self.all[..known].iter().filter(again).map(|one| one.entry).collect();
        before.dedup();
        before
    }

    /// The entries with the versions before the page in block `block` of `entry`, where that is the
    /// newest one.
    pub fn before(&self, entry: u64, block: usize) -> Vec<u64> {
        let Some(at) = self.all.iter().position(|one| (one.entry, one.block) == (entry, block))
        else {
            return Vec::new();
        };
        let its = &self.all[at];
        let same = |one: &&Stand| its.of.is_some() && one.of == its.of;
        if self.all[at + 1..].iter().any(|one| same(&one)) {
            return Vec::new();
        }
        let mut before: Vec<u64> =
            self.all[..at].iter().filter(same).map(|one| one.entry).collect();
        before.dedup();
        before
    }

    /// What was told of the page in `file` as it was written last; `None`: no answer has it.
    pub fn told(&self, file: &str) -> Option<&Told> {
        self.all.iter().rev().map(|one| &one.told).find(|told| told.file == file)
    }

    /// Which version the page in block `block` of `entry` is; `None`: it was not looked at yet.
    pub fn at(&self, entry: u64, block: usize) -> Option<Version> {
        let its = self.all.iter().find(|one| (one.entry, one.block) == (entry, block))?;
        let same = |one: &&Stand| its.of.is_some() && one.of == its.of;
        // The same words once more are the same version, and it is the newest again.
        let mut last: HashMap<&str, usize> = HashMap::new();
        for (i, one) in self.all.iter().enumerate().filter(|(_, one)| same(one)) {
            last.insert(&one.told.file, i);
        }
        let mine = last.get(its.told.file.as_str()).copied();
        let newest = last.values().max().map(|i| &self.all[*i]);
        let number = mine.map_or(1, |mine| last.values().filter(|i| **i <= mine).count());
        let newest = newest.filter(|one| (one.entry, one.block) != (entry, block));
        Some(Version {
            file: its.told.file.clone(),
            number,
            all: last.len().max(1),
            newest: newest.map(|one| (one.entry, one.block)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(title: &str, html: &str) -> String {
        format!("```html page {title}\n{html}\n```\n")
    }

    fn thread(texts: &[String], open: bool) -> Thread {
        let mut thread = Thread::default();
        for (n, text) in texts.iter().enumerate() {
            let open = open && n + 1 == texts.len();
            thread.push(Some(1000), "", Kind::Text { text: text.clone(), open });
        }
        thread
    }

    /// What `at` says of the first block of each entry: which of how many, and the entry of the
    /// newest one.
    fn all(versions: &Versions, thread: &Thread) -> Vec<Option<(usize, usize, Option<u64>)>> {
        let of =
            |id| versions.at(id, 0).map(|v| (v.number, v.all, v.newest.map(|(entry, _)| entry)));
        thread.entries().iter().map(|entry| of(entry.id)).collect()
    }

    /// WHEN an agent writes a page again under its title THEN each knows which version it is and
    /// where the newest one stands; one that is still being written is none yet.
    #[test]
    fn the_same_title_makes_the_next_version() {
        let texts = [page("Map", "1"), page("Seats", "1"), page("map v2", "2"), page("Map", "3")];
        let mut versions = Versions::default();
        let writes = thread(&texts, true);
        assert!(versions.follow(&writes).is_empty(), "there was none before");
        let ids: Vec<u64> = writes.entries().iter().map(|e| e.id).collect();
        let first = [Some((1, 2, Some(ids[2]))), Some((1, 1, None)), Some((2, 2, None)), None];
        assert_eq!(all(&versions, &writes), first);
        let done = thread(&texts, false);
        for before in [vec![ids[0], ids[2]], Vec::new()] {
            assert_eq!(versions.follow(&done), before);
            let newest = Some(ids[3]);
            let now = [(1, 3, newest), (1, 1, None), (2, 3, newest), (3, 3, None)].map(Some);
            assert_eq!(all(&versions, &done), now);
        }
        let before = [0, 1, 2, 3].map(|n: usize| versions.before(ids[n], 0));
        assert_eq!(before, [vec![], vec![], vec![], vec![ids[0], ids[2]]]);
        // Another conversation is counted anew.
        let other = thread(&texts[..1], false);
        versions.follow(&other);
        assert_eq!(all(&versions, &other), [Some((1, 1, None))]);
    }

    /// WHEN a page has no title, stands twice in one answer or comes back as it was THEN it is a
    /// page of its own, two pages, and the newest again.
    #[test]
    fn what_is_no_version_and_what_is_one_again() {
        let bare = page("", "x");
        let texts = [bare.clone(), bare.replace('x', "y")];
        let its = thread(&texts, false);
        let mut versions = Versions::default();
        versions.follow(&its);
        assert_eq!(all(&versions, &its), [Some((1, 1, None)); 2]);

        let twice = format!("{}\n{}", page("Map", "a"), page("Map", "b"));
        let its = thread(&[twice], false);
        let mut versions = Versions::default();
        versions.follow(&its);
        let id = its.entries()[0].id;
        for block in 0..2 {
            let one = versions.at(id, block).expect("a page");
            assert_eq!((one.number, one.all, one.newest), (1, 1, None));
        }

        let texts = ["1", "2", "1"].map(|html| page("Map", html));
        let its = thread(&texts, false);
        let mut versions = Versions::default();
        versions.follow(&its);
        let last = Some(its.entries()[2].id);
        let told = versions.told(&crate::page::file_name("Map", "1")).expect("it is in an answer");
        assert_eq!((told.title.as_str(), told.nth, told.at), ("Map", 0, Some(1000)));
        assert!(versions.told("map-0.html").is_none());
        // Going back to the first makes that the second of two.
        assert_eq!(all(&versions, &its), [(2, 2, last), (1, 2, last), (2, 2, None)].map(Some));
        assert_eq!(versions.at(99, 0), None);
    }
}
