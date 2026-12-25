//! When the changes of a checkout are read again. No file watcher: one over `node_modules` and the
//! build folders costs more than the status does, and Linux runs out of watches. Instead a look at
//! a few of git's files every other second, while somebody is looking.
//!
//! Nothing here has a clock or a timer: whoever holds the [`Refresher`] tells it the time, asks it
//! every [`TICK`] whether a read is due, and says when one is done.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::service::{Disk, RepoAt};
use crate::status::RepoStatus;

/// How often [`Refresher::due`] is asked and a [`Stamp`] is taken, while the list shows.
pub const TICK: Duration = Duration::from_secs(2);

/// Why a read is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The app itself changed something, or the user asked.
    OwnWrite,
    /// An agent in this checkout stopped working.
    AgentRested,
}

/// Decides when the next read starts. One at a time: whatever is asked for while one runs makes
/// exactly one more. A read that took long is not repeated soon.
#[derive(Debug, Default)]
pub struct Refresher {
    shown: bool,
    front: bool,
    running: bool,
    wanted: Option<Wanted>,
    /// When the last read ended, and how long it took.
    last: Option<(u64, u64)>,
    /// What git's files looked like when the last read began.
    stamp: Option<Stamp>,
    /// The checkout is on a server: a read just so is dear there, and git's files say nothing.
    far: bool,
}

/// How much longer a server's checkout waits for a read nothing asked for.
const FAR: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Wanted {
    /// As soon as the pause after the last read is over.
    Soon,
    AtOnce,
}

impl Refresher {
    /// For a checkout on a server.
    pub fn on_a_server() -> Refresher {
        Refresher { far: true, ..Refresher::default() }
    }

    /// The list came up or went. It is read at once when it comes up.
    pub fn show(&mut self, shown: bool) {
        if shown && !self.shown {
            self.want(Wanted::AtOnce);
        }
        self.shown = shown;
    }

    /// The window came to the front or went from there. In the background nothing is read.
    pub fn front(&mut self, front: bool) {
        if front && !self.front {
            self.want(Wanted::AtOnce);
        }
        self.front = front;
    }

    pub fn hint(&mut self, why: Why) {
        self.want(match why {
            Why::OwnWrite => Wanted::AtOnce,
            Why::AgentRested => Wanted::Soon,
        });
    }

    /// What git's files look like now. Another picture than the last read began with means that
    /// somebody ran git. While a read runs this says nothing: the look after it does.
    pub fn stamp(&mut self, now: &Stamp) {
        if !self.running && self.stamp.as_ref().is_some_and(|last| last != now) {
            self.want(Wanted::Soon);
        }
    }

    /// Whether to start a read now; true means that it runs from here on, until [`Self::done`].
    /// An edit touches none of git's files, so without any hint there is one now and then too.
    pub fn due(&mut self, now_ms: u64) -> bool {
        if !self.shown || !self.front || self.running {
            return false;
        }
        let due = self.last.is_none_or(|(ended, took)| {
            let pause = match self.wanted {
                Some(Wanted::AtOnce) => 0,
                Some(Wanted::Soon) => took.saturating_mul(3).max(1_000),
                None => {
                    let pause = took.saturating_mul(20).clamp(10_000, 120_000);
                    if self.far { pause * FAR } else { pause }
                }
            };
            now_ms >= ended.saturating_add(pause)
        });
        if due {
            self.running = true;
            self.wanted = None;
        }
        due
    }

    /// The read is over, with an answer or without. `stamp` was taken before it began, so what
    /// happened meanwhile shows at the next look.
    pub fn done(&mut self, took_ms: u64, stamp: Option<Stamp>, now_ms: u64) {
        self.running = false;
        self.last = Some((now_ms, took_ms));
        self.stamp = stamp.or(self.stamp.take());
    }

    fn want(&mut self, wanted: Wanted) {
        self.wanted = self.wanted.max(Some(wanted));
    }
}

/// When git last wrote the files a status depends on, and how long they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp(Vec<Option<(SystemTime, u64)>>);

/// In the checkout's own git folder.
const OWN: [&str; 9] = [
    "HEAD",
    "index",
    "logs/HEAD",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
    "FETCH_HEAD",
];

/// In the one all worktrees of the repository share.
const SHARED: [&str; 3] = ["packed-refs", "refs/stash", "reftable/tables.list"];

fn look(folder: &Path, name: &str) -> Option<(SystemTime, u64)> {
    let meta = fs::symlink_metadata(folder.join(name)).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl Stamp {
    /// Looks at a dozen files, no git process. `status` names the branch and its upstream, whose
    /// refs count too: a commit made elsewhere, a push, a fetch. Of a server's checkout there is
    /// nothing to look at: every stamp of it is the same.
    pub fn read(at: &RepoAt, status: &RepoStatus) -> Stamp {
        if at.disk != Disk::Here {
            return Stamp(Vec::new());
        }
        let branch = status.branch.as_ref().map(|name| format!("refs/heads/{name}"));
        let upstream = status.upstream.as_ref().map(|name| format!("refs/remotes/{name}"));
        let refs = [branch, upstream];
        let shared = SHARED.into_iter().chain(refs.iter().flatten().map(String::as_str));
        let own = OWN.iter().map(|name| look(&at.git_dir, name));
        Stamp(own.chain(shared.map(|name| look(&at.common_dir, name))).collect())
    }

    /// The same for what a checkout is on and how far that is from its upstream alone: an edit, the
    /// index or a stash changes nothing of it. `own` and `common` are its two git folders.
    pub(crate) fn of_refs(own: &Path, common: &Path, status: &RepoStatus) -> Stamp {
        let local = |name: &String| format!("refs/heads/{name}");
        let refs = [
            status.branch.as_ref().map(local),
            // One that follows a branch of the same repository names it alone.
            status.upstream.as_ref().map(local),
            status.upstream.as_ref().map(|name| format!("refs/remotes/{name}")),
        ];
        let here = ["HEAD", "reftable/tables.list"].map(|name| look(own, name));
        let shared = ["packed-refs", "reftable/tables.list", "config"];
        let shared = shared.into_iter().chain(refs.iter().flatten().map(String::as_str));
        Stamp(here.into_iter().chain(shared.map(|name| look(common, name))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On screen, and read once: it took `took` and ended at 100 s.
    fn read_once(took: u64) -> Refresher {
        let mut r = Refresher::default();
        r.show(true);
        r.front(true);
        assert!(r.due(100_000 - took));
        r.done(took, Some(stamp(1)), 100_000);
        r
    }

    fn stamp(len: u64) -> Stamp {
        Stamp(vec![Some((SystemTime::UNIX_EPOCH, len)), None])
    }

    /// The first second after 100 s at which a read is due.
    fn next(r: &mut Refresher) -> u64 {
        (0..1000).find(|s| r.due(100_000 + s * 1000)).unwrap()
    }

    #[test]
    fn nothing_is_read_while_nobody_looks() {
        let mut r = Refresher::default();
        r.hint(Why::OwnWrite);
        assert!(!r.due(1_000_000));
        r.show(true);
        assert!(!r.due(1_000_000), "the window is behind another");
        r.front(true);
        assert!(r.due(1_000_000));
        r.done(5, None, 1_000_005);
        r.front(false);
        assert!(!r.due(9_000_000));
        r.front(true);
        assert!(r.due(9_000_000), "back in front: at once");
        r.done(5, None, 9_000_005);
        r.show(false);
        r.hint(Why::OwnWrite);
        assert!(!r.due(9_900_000));
        r.show(true);
        assert!(r.due(9_900_000));
    }

    #[test]
    fn hints_during_a_read_make_one_more_and_not_two() {
        let mut r = read_once(10);
        r.hint(Why::OwnWrite);
        assert!(r.due(100_000));
        for why in [Why::OwnWrite, Why::AgentRested, Why::OwnWrite] {
            r.hint(why);
            assert!(!r.due(100_005), "one read at a time");
        }
        r.done(10, None, 100_010);
        assert!(r.due(100_010));
        r.done(10, None, 100_020);
        assert!(!r.due(100_021));
    }

    #[test]
    fn a_read_that_took_long_is_not_repeated_soon() {
        for (took, soon, idle) in [(10, 1, 10), (2_000, 6, 40), (15_000, 45, 120)] {
            let mut r = read_once(took);
            r.hint(Why::AgentRested);
            assert_eq!(next(&mut r), soon, "after {took} ms, asked for");
            assert_eq!(next(&mut read_once(took)), idle, "after {took} ms, just so");
            let mut r = read_once(took);
            r.hint(Why::OwnWrite);
            r.hint(Why::AgentRested);
            assert_eq!(next(&mut r), 0, "the user's own step waits for nothing");
        }
    }

    #[test]
    fn a_change_in_git_s_files_asks_for_a_read_until_one_began_with_it() {
        let mut r = read_once(10);
        r.stamp(&stamp(1));
        assert!(!r.due(102_000), "nothing changed");
        r.stamp(&stamp(2));
        assert!(r.due(104_000));
        r.stamp(&stamp(2));
        // The read began with this picture; the one after it is another.
        r.done(10, Some(stamp(2)), 104_010);
        r.stamp(&stamp(2));
        assert!(!r.due(106_000));
        r.stamp(&stamp(3));
        assert!(r.due(108_000));
    }
}
