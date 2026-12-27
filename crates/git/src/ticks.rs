//! Which files the next commit takes: a tick per file, all of them ticked at the start.
//!
//! The index stays as it is until the commit ([`crate::service::Git::commit`]). So a tick is what the
//! user sees and changes, and what somebody else stages (an agent, the user in a terminal, a part of
//! a file in the diff) shows as ticks too: files that are staged already are the ticked ones.

use std::collections::{HashMap, HashSet};

use crate::changes::{Changes, Entry, EntryKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tick {
    Off,
    /// Only the part of it that is staged goes in.
    Half,
    On,
}

impl Tick {
    /// Of what is staged of a file, and of what is not.
    fn staged(entry: &Entry) -> Tick {
        match (entry.is_staged(), entry.is_unstaged()) {
            (true, false) => Tick::On,
            (true, true) => Tick::Half,
            _ => Tick::Off,
        }
    }
}

/// A list with the tick of each of its rows: what a commit was pressed for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ticked {
    pub changes: Changes,
    /// One for each of its entries.
    pub ticks: Vec<Tick>,
}

impl Ticked {
    pub fn rows(&self) -> impl Iterator<Item = (&Entry, Tick)> {
        self.changes.entries.iter().zip(self.ticks.iter().copied())
    }

    /// How many files go in, whole or in part.
    pub fn count(&self) -> usize {
        self.ticks.iter().filter(|tick| **tick != Tick::Off).count()
    }
}

/// What was set for one file, and what was staged of it then. It counts only while that is staged
/// of it: what somebody stages shows, and the tick is back once they take it out again.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pick {
    tick: Tick,
    index: char,
    index_id: String,
    /// Left out of a commit that was made since. The files that come after that are none of its
    /// business: they are ticked as if it was not there.
    aside: bool,
}

impl Pick {
    fn new(entry: &Entry, tick: Tick) -> Pick {
        Pick { tick, index: entry.index, index_id: entry.index_id.clone(), aside: false }
    }

    fn is_of(&self, entry: &Entry) -> bool {
        (self.index, self.index_id.as_str()) == (entry.index, entry.index_id.as_str())
    }
}

/// The ticks of one checkout. Until the user sets one they follow from what is staged. A list read in
/// the middle of a commit of ours changes none of them.
#[derive(Clone, Debug, Default)]
pub struct Ticks {
    picks: HashMap<String, Pick>,
    /// The paths of the last list.
    seen: Option<HashSet<String>>,
}

/// Whether a commit can take this row at all. A conflict has a group of its own, a repository inside
/// this one would be kept as a link to nowhere, and a name that is no text reaches no file.
pub fn can_tick(entry: &Entry) -> bool {
    entry.conflict.is_none() && entry.kind != EntryKind::Repository && entry.has_valid_name()
}

/// Whether its tick stays: a merge takes in all that came with it.
pub fn is_fixed(entry: &Entry, merging: bool) -> bool {
    merging && entry.is_staged() && !entry.is_unstaged()
}

impl Ticks {
    pub fn tick(&self, changes: &Changes, entry: &Entry, merging: bool) -> Tick {
        if !can_tick(entry) {
            // One that is staged goes in all the same.
            return Tick::staged(entry);
        }
        match self.picked(entry) {
            Some(tick) if tick == Tick::On || !merging || !entry.is_staged() => tick,
            None if !self.go_by_staging(changes, merging) => Tick::On,
            _ => Tick::staged(entry),
        }
    }

    /// The tick that was set for `entry`, or what is staged of it by now where that is another part.
    fn picked(&self, entry: &Entry) -> Option<Tick> {
        let pick = self.picks.get(&entry.path)?;
        Some(if pick.is_of(entry) { pick.tick } else { Tick::staged(entry) })
    }

    /// Whether a file nothing was set for has the tick of its staging. What a commit left out is
    /// staged for itself alone.
    fn go_by_staging(&self, changes: &Changes, merging: bool) -> bool {
        let aside = |entry: &Entry| {
            self.picks.get(&entry.path).is_some_and(|pick| pick.aside && pick.is_of(entry))
        };
        merging || changes.entries.iter().any(|entry| entry.is_staged() && !aside(entry))
    }

    /// The list with its ticks.
    pub fn of(&self, changes: &Changes, merging: bool) -> Ticked {
        // `tick` looks for a staged one for each row.
        let staged = self.go_by_staging(changes, merging);
        let tick = |entry: &Entry| match self.picks.contains_key(&entry.path) || !can_tick(entry) {
            true => self.tick(changes, entry, merging),
            false if staged => Tick::staged(entry),
            false => Tick::On,
        };
        let ticks = changes.entries.iter().map(tick).collect();
        Ticked { changes: changes.clone(), ticks }
    }

    /// A new list was read. Ticks stay where the file does, and a new file is ticked while all others
    /// are.
    pub fn follow(&mut self, changes: &Changes) {
        let paths: HashSet<String> = changes.entries.iter().map(|e| e.path.clone()).collect();
        let by_path: HashMap<&str, &Entry> =
            changes.entries.iter().map(|e| (e.path.as_str(), e)).collect();
        self.picks
            .retain(|path, _| by_path.get(path.as_str()).is_some_and(|entry| can_tick(entry)));
        let own = self.picks.iter().filter(|(_, pick)| !pick.aside);
        let own: Vec<Tick> =
            own.filter_map(|(path, _)| self.picked(by_path.get(path.as_str())?)).collect();
        if let (Some(seen), false) = (&self.seen, own.is_empty()) {
            let all = own.iter().all(|tick| *tick == Tick::On);
            let new = changes.entries.iter().filter(|e| !seen.contains(&e.path) && can_tick(e));
            for entry in new.filter(|e| !self.picks.contains_key(&e.path)).collect::<Vec<_>>() {
                let tick = match Tick::staged(entry) {
                    Tick::Off if all => Tick::On,
                    staged => staged,
                };
                self.picks.insert(entry.path.clone(), Pick::new(entry, tick));
            }
        }
        self.seen = Some(paths);
    }

    /// Keeps every tick as it is now, whatever is staged from here on.
    pub fn hold(&mut self, changes: &Changes, merging: bool) {
        let now = self.of(changes, merging);
        for (entry, tick) in now.rows().filter(|(entry, _)| can_tick(entry)) {
            if !self.picks.get(&entry.path).is_some_and(|pick| pick.is_of(entry)) {
                self.picks.insert(entry.path.clone(), Pick::new(entry, tick));
            }
        }
    }

    /// Ticks the files `paths`, or takes their ticks away.
    pub fn set(&mut self, changes: &Changes, paths: &[&str], on: bool, merging: bool) {
        self.hold(changes, merging);
        let paths: HashSet<&str> = paths.iter().copied().collect();
        for entry in changes.entries.iter().filter(|e| paths.contains(e.path.as_str())) {
            if can_tick(entry) && !is_fixed(entry, merging) {
                let tick = if on { Tick::On } else { Tick::Off };
                self.picks.insert(entry.path.clone(), Pick::new(entry, tick));
            }
        }
    }

    /// Only what is staged of the file `path` goes in.
    pub fn staged_part(&mut self, changes: &Changes, path: &str, merging: bool) {
        self.hold(changes, merging);
        if let Some(entry) = changes.entries.iter().find(|e| e.path == path && can_tick(e)) {
            self.picks.insert(entry.path.clone(), Pick::new(entry, Tick::staged(entry)));
        }
    }

    /// A press on the tick of the file `path`. One that is staged in part goes round: the part,
    /// all of it, nothing.
    pub fn press(&mut self, changes: &Changes, path: &str, merging: bool) {
        let Some(entry) = changes.entries.iter().find(|e| e.path == path) else { return };
        if !can_tick(entry) || is_fixed(entry, merging) {
            return;
        }
        let in_part = Tick::staged(entry) == Tick::Half;
        let next = match self.tick(changes, entry, merging) {
            Tick::Half => Tick::On,
            Tick::On if in_part && merging => Tick::Half,
            Tick::On => Tick::Off,
            Tick::Off if in_part => Tick::Half,
            Tick::Off => Tick::On,
        };
        self.hold(changes, merging);
        self.picks.insert(entry.path.clone(), Pick::new(entry, next));
    }

    /// A commit was made. What it left out stays without a tick, and says nothing about the files
    /// that come from here on.
    pub fn committed(&mut self) {
        self.picks.retain(|_, pick| pick.tick == Tick::Off);
        self.picks.values_mut().for_each(|pick| pick.aside = true);
    }
}

/// The tick over all of them: whether every one that can go in does.
pub fn over_all(ticked: &Ticked) -> Tick {
    let mut found = None;
    for (_, tick) in ticked.rows().filter(|(entry, _)| can_tick(entry)) {
        found = Some(match found {
            None => tick,
            Some(all) if all == tick => tick,
            Some(_) => return Tick::Half,
        });
    }
    found.unwrap_or(Tick::Off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::parse;

    /// A list from `XY path` rows, as `states` of the real tests writes them.
    fn list(rows: &[&str]) -> Changes {
        let id = "1111111111111111111111111111111111111111";
        let row = |row: &&str| match row.split_once(' ').unwrap() {
            ("??", path) => format!("? {path}\0"),
            ("UU", path) => format!("u UU N... 1 1 1 1 a b c {path}\0"),
            (xy, path) => format!("1 {xy} N... 100644 100644 100644 {id} {id} {path}\0"),
        };
        parse(&rows.iter().map(row).collect::<String>())
    }

    fn shown(ticks: &Ticks, changes: &Changes, merging: bool) -> String {
        let mark = |(entry, tick): (&Entry, Tick)| {
            let mark = match tick {
                Tick::Off => ' ',
                Tick::Half => '-',
                Tick::On => 'x',
            };
            format!("[{mark}] {}", entry.path)
        };
        ticks.of(changes, merging).rows().map(mark).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn all_are_ticked_until_something_is_staged() {
        let mut ticks = Ticks::default();
        let clean = list(&[".M a", "?? b"]);
        ticks.follow(&clean);
        assert_eq!(shown(&ticks, &clean, false), "[x] a, [x] b");
        // An agent stages one, and a part of another.
        let staged = list(&["M. a", "MM c", "?? b"]);
        ticks.follow(&staged);
        assert_eq!(shown(&ticks, &staged, false), "[x] a, [-] c, [ ] b");
        assert_eq!(ticks.of(&staged, false).count(), 2);
        assert_eq!(over_all(&ticks.of(&staged, false)), Tick::Half);
        // And commits it: the rest is as at the start.
        ticks.follow(&clean);
        assert_eq!(shown(&ticks, &clean, false), "[x] a, [x] b");
        assert_eq!(over_all(&ticks.of(&clean, false)), Tick::On);
    }

    #[test]
    fn a_tick_stays_while_the_list_changes() {
        let mut ticks = Ticks::default();
        let first = list(&[".M a", ".M b"]);
        ticks.follow(&first);
        ticks.press(&first, "a", false);
        assert_eq!(shown(&ticks, &first, false), "[ ] a, [x] b");
        // Not all are ticked, so a new one is not either.
        let more = list(&[".M a", ".M b", "?? c"]);
        ticks.follow(&more);
        assert_eq!(shown(&ticks, &more, false), "[ ] a, [x] b, [ ] c");
        // Once all are, it is.
        ticks.set(&more, &["a", "c"], true, false);
        let most = list(&[".M a", ".M b", "?? c", "?? d"]);
        ticks.follow(&most);
        assert_eq!(shown(&ticks, &most, false), "[x] a, [x] b, [x] c, [x] d");
        // What somebody stages after a press changes that file alone.
        let staged = list(&[".M a", "MM b", "?? c", "?? d"]);
        ticks.follow(&staged);
        assert_eq!(shown(&ticks, &staged, false), "[x] a, [-] b, [x] c, [x] d");
        // A file that went and came back is a new one.
        ticks.press(&staged, "a", false);
        ticks.follow(&list(&["?? c"]));
        ticks.follow(&more);
        assert_eq!(shown(&ticks, &more, false), "[x] a, [x] b, [x] c");
    }

    #[test]
    fn a_file_staged_in_part_goes_round_part_all_nothing() {
        let mut ticks = Ticks::default();
        let changes = list(&["MM a", ".M b"]);
        ticks.follow(&changes);
        let mut round = Vec::new();
        for _ in 0..4 {
            round.push(shown(&ticks, &changes, false));
            ticks.press(&changes, "a", false);
        }
        assert_eq!(round, ["[-] a, [ ] b", "[x] a, [ ] b", "[ ] a, [ ] b", "[-] a, [ ] b"]);
        ticks.staged_part(&changes, "a", false);
        ticks.set(&changes, &["b"], true, false);
        ticks.staged_part(&changes, "b", false);
        assert_eq!(shown(&ticks, &changes, false), "[-] a, [ ] b", "nothing of b is staged");
        // Its last part is taken out in the diff: that does not tick the others.
        let mut ticks = Ticks::default();
        ticks.hold(&changes, false);
        let out = list(&[".M a", ".M b"]);
        ticks.follow(&out);
        assert_eq!(shown(&ticks, &out, false), "[ ] a, [ ] b");
    }

    #[test]
    fn what_a_commit_left_out_stays_out_and_later_files_go_in() {
        let mut ticks = Ticks::default();
        let first = list(&[".M a", ".M local"]);
        ticks.follow(&first);
        ticks.press(&first, "local", false);
        ticks.committed();
        ticks.follow(&list(&[".M local"]));
        let next = list(&[".M a", ".M local", "?? new"]);
        ticks.follow(&next);
        assert_eq!(shown(&ticks, &next, false), "[x] a, [ ] local, [x] new");
        assert_eq!(ticks.of(&next, false).count(), 2);
    }

    /// A commit that a hook refuses stages the files and takes them out again, and so does an agent
    /// that thinks better of it. A list read in between changes no tick.
    #[test]
    fn what_was_staged_for_a_moment_leaves_the_ticks_alone() {
        let round = |before: &[&str], out: &str, during: &[&str], then: &str| {
            let mut ticks = Ticks::default();
            let before = list(before);
            ticks.follow(&before);
            ticks.set(&before, &["a", "b", "new"], true, false);
            ticks.set(&before, &[out], false, false);
            let was = shown(&ticks, &before, false);
            ticks.follow(&list(during));
            assert_eq!(shown(&ticks, &list(during), false), then);
            ticks.follow(&before);
            assert_eq!(shown(&ticks, &before, false), was);
            was
        };
        let was = round(
            &[".M a", ".M b", "?? new"],
            "b",
            &["M. a", ".M b", "A. new"],
            "[x] a, [ ] b, [x] new",
        );
        assert_eq!(was, "[x] a, [ ] b, [x] new");
        // One that is staged and left out is not staged in the meantime.
        let was = round(&[".M a", "M. b"], "b", &["M. a", ".M b"], "[x] a, [ ] b");
        assert_eq!(was, "[x] a, [ ] b");
        // Nor does an agent's `git add` of what the user left out, taken back, tick it.
        let was = round(&[".M a", ".M b"], "b", &[".M a", "M. b"], "[x] a, [x] b");
        assert_eq!(was, "[x] a, [ ] b");
    }

    /// An agent staged one, the user left it out of a commit: it is staged still, and the files that
    /// come from then on go in all the same.
    #[test]
    fn one_that_is_staged_and_left_out_says_nothing_about_later_files() {
        let mut ticks = Ticks::default();
        let first = list(&[".M a", "M. local"]);
        ticks.follow(&first);
        ticks.set(&first, &["a"], true, false);
        ticks.set(&first, &["local"], false, false);
        ticks.committed();
        ticks.follow(&list(&["M. local"]));
        let next = list(&[".M a", "M. local", "?? new"]);
        ticks.follow(&next);
        assert_eq!(shown(&ticks, &next, false), "[x] a, [ ] local, [x] new");
        // Somebody stages another one: that is what the next commit is made of.
        let more = list(&[".M a", "M. local", "A. new"]);
        ticks.follow(&more);
        assert_eq!(shown(&ticks, &more, false), "[ ] a, [ ] local, [x] new");
    }

    #[test]
    fn a_merge_keeps_what_came_with_it_and_a_conflict_has_no_tick() {
        let mut ticks = Ticks::default();
        let merge = list(&["M. theirs", "MM both", ".M mine", "UU fight"]);
        ticks.follow(&merge);
        let start = "[x] theirs, [-] both, [ ] mine, [ ] fight";
        assert_eq!(shown(&ticks, &merge, true), start);
        ticks.press(&merge, "theirs", true);
        ticks.set(&merge, &["theirs", "fight"], false, true);
        ticks.set(&merge, &["fight"], true, true);
        assert_eq!(shown(&ticks, &merge, true), start);
        ticks.press(&merge, "both", true);
        assert_eq!(shown(&ticks, &merge, true), "[x] theirs, [x] both, [ ] mine, [ ] fight");
        ticks.press(&merge, "both", true);
        assert_eq!(shown(&ticks, &merge, true), start);
    }

    #[test]
    fn a_repository_inside_cannot_be_ticked() {
        let mut changes = list(&[".M a", "?? inner/"]);
        changes.entries[1].kind = EntryKind::Repository;
        let mut ticks = Ticks::default();
        ticks.follow(&changes);
        ticks.press(&changes, "inner/", false);
        ticks.set(&changes, &["inner/"], true, false);
        assert_eq!(shown(&ticks, &changes, false), "[x] a, [ ] inner/");
        assert_eq!(over_all(&ticks.of(&changes, false)), Tick::On);
    }
}
