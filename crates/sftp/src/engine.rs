//! The transfer queue: copies sources from one side into a folder on another (or the same) side,
//! recursively, with progress, cancel and conflict questions. It knows nothing about SSH or the UI:
//! it gets two [`Fs`] and a way to ask, so it is tested on real folders and a real `sftp-server`
//! alike.
//!
//! SAFETY RULES, in the order a transfer meets them:
//! 1. Every name that becomes a DESTINATION path segment is checked for the destination first
//!    ([`trunkr_core::sftp::safe_local_name`] on this device,
//!    [`trunkr_core::sftp::safe_remote_name`] on a host). One that fails is
//!    SKIPPED and counted, never repaired: a repaired name can alias a file that is already there.
//!    On a download a server chose these names.
//! 2. Every destination path is checked again to sit strictly inside the destination folder after
//!    joining ([`is_inside`]): a second guard, so a later change to rule 1 cannot quietly become a
//!    path traversal.
//! 3. The walk follows NO link inside a folder, to files neither: a link to `/` copies the disk, a
//!    loop never ends, and `README -> ~/.ssh/id_ed25519` in a cloned folder would upload the key.
//!    Only a link the user selected by name is followed, and only to a file.
//! 4. A folder is never copied into itself, and a file never onto itself.
//! 5. Bytes go to a hidden [`names::PART_PREFIX`]`…` file first (opened only where nothing is, so never
//!    through a planted link) and are renamed into place once complete, under one engine-wide lock
//!    that checks the name again. The user's file is never opened for writing, so a failed read, a
//!    cancel or a crash cannot empty or delete it, and two writers can never both take one free
//!    name.
//!
//! A transfer runs on a thread of its own, lists folders and copies files on a few more, and blocks
//! while the user answers a question.

use crate::lock;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Instant;
use trunkr_core::names;

use icu_normalizer::ComposingNormalizerBorrowed;
use trunkr_core::sftp::{Kind, LinkTo, keep_both_name};

use crate::fs::{Fs, WriteFile, is_inside};
use crate::session::{Error, ErrorKind, Result};

/// Folder listings (and source stats) in flight while walking. Requests on one SFTP session are
/// pipelined, so the wait is per round trip: a walk that waited for each of 223 folders sat at
/// "Preparing…" for 39 s.
const WALK_CONCURRENCY: usize = 16;
/// Transfers running at once.
const MAX_JOBS: usize = 2;
/// Files copied at once per transfer: a small file is about four round trips.
const FILES_PER_JOB: usize = 8;
/// How often a name is looked for again before the transfer gives up.
const ROUNDS: usize = 50;
/// Folders and files one transfer takes at most: past this a server is making a tree up, and
/// the walk fails rather than grow without end.
const MAX_PLAN_ITEMS: usize = 1_000_000;
/// The memory those items and the folders still to list take at most. The count alone is no
/// bound: every item holds its whole path, so a deep chain of long names stays far below
/// [`MAX_PLAN_ITEMS`] and still runs into gigabytes.
const MAX_PLAN_BYTES: usize = 256 << 20;
/// How far past its listed size a file may run while it is copied: a log that is being written
/// grows meanwhile. Past this the source sends what it never listed (a hostile server would fill
/// the disk), and the file fails.
/// shortcut: a server that sends no size lists 0, so its files stop at this margin; make the
/// listed size an Option if such a server turns up.
const GROWTH_MARGIN: u64 = 64 << 20;
/// Why a file failed that ran past [`GROWTH_MARGIN`].
const TOO_LARGE: &str = "Larger than its listed size";

/// One side of a transfer.
#[derive(Clone)]
pub struct Endpoint {
    pub fs: Arc<dyn Fs>,
    /// What the transfer row calls it ("Local", "core-sw").
    pub label: String,
    /// The same id is the same file system.
    pub id: String,
}

/// What the user decided about a name that is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

/// A question about a name that is taken.
#[derive(Clone, Debug)]
pub struct Question {
    pub transfer: u64,
    pub name: String,
    pub dest: String,
    pub is_dir: bool,
    /// Turns true when the transfer is cancelled while the question waits: the asker then stops
    /// waiting and answers Cancel.
    pub cancelled: Arc<AtomicBool>,
}

impl PartialEq for Question {
    fn eq(&self, other: &Self) -> bool {
        (self.transfer, &self.name, &self.dest, self.is_dir)
            == (other.transfer, &other.name, &other.dest, other.is_dir)
    }
}

impl Eq for Question {}

/// Asks the user (blocking the transfer's thread until they answer): the action, and whether it
/// holds for every later question of this transfer. A question nobody answers is a Cancel.
pub type Ask = Arc<dyn Fn(Question) -> (ConflictAction, bool) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl State {
    pub fn finished(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Cancelled)
    }
}

/// A transfer as its row shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub id: u64,
    /// "report.pdf" or "3 items".
    pub label: String,
    pub from_label: String,
    pub to_label: String,
    pub state: State,
    pub bytes_done: u64,
    /// `None` while the sources are still walked.
    pub bytes_total: Option<u64>,
    pub files_done: u64,
    pub files_total: Option<u64>,
    /// Files found so far while walking.
    pub files_found: u64,
    pub skipped: u64,
    pub failed: u64,
    pub bytes_per_sec: f64,
    /// What was skipped or failed, and how often ("broken links (2)").
    pub notes: Vec<String>,
    /// The file being copied (relative to the transfer's root).
    pub current: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
struct PlanItem {
    dir: bool,
    src: String,
    /// The segments below the destination folder, the source's own name first.
    rel: Vec<String>,
    size: u64,
    mtime_ms: Option<f64>,
    mode: Option<u32>,
}

/// About the memory a path and its segments take, as a plan item or a folder still to list.
fn path_bytes(src: &str, rel: &[String]) -> usize {
    let segments: usize = rel.iter().map(|r| std::mem::size_of::<String>() + r.len()).sum();
    std::mem::size_of::<PlanItem>() + src.len() + segments
}

struct Job {
    id: u64,
    /// The sides' ids ([`Endpoint::id`]): they outlive the sides.
    from_id: String,
    to_id: String,
    /// The two file systems and the asker, only until the transfer is finished: a host's `Fs`
    /// owns its ssh process (and the asker the window's prompter), and a finished row stays in
    /// the list until Clear finished, with no window open perhaps.
    ends: Mutex<Option<Ends>>,
    sources: Vec<String>,
    to_dir: String,
    cancel: Arc<AtomicBool>,
    /// Its thread has not finished yet (a cancelled transfer can still be winding down).
    running: AtomicBool,
    snap: Mutex<Snapshot>,
    bytes: AtomicU64,
    apply_to_all: Mutex<Option<ConflictAction>>,
    /// One question at a time per transfer.
    asking: Mutex<()>,
    notes: Mutex<Vec<(String, u64)>>,
    rate: Mutex<(u64, Instant)>,
}

/// What a transfer works with while it runs.
#[derive(Clone)]
struct Ends {
    from: Arc<dyn Fs>,
    to: Arc<dyn Fs>,
    ask: Ask,
}

fn cancelled() -> Error {
    Error::new(ErrorKind::Failed, "Cancelled")
}

impl Job {
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) { Err(cancelled()) } else { Ok(()) }
    }

    /// Its sides; once released (the transfer finished) a Cancelled error.
    fn ends(&self) -> Result<Ends> {
        lock(&self.ends).clone().ok_or_else(cancelled)
    }

    /// Lets go of its sides: the last transfer on a closed window's host ends that ssh.
    fn release(&self) {
        let ends = lock(&self.ends).take();
        drop(ends); // outside the lock: a session's drop waits for its process
    }

    fn with(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut lock(&self.snap));
    }

    fn note(&self, key: &str) {
        let mut notes = lock(&self.notes);
        match notes.iter_mut().find(|(k, _)| k == key) {
            Some((_, n)) => *n += 1,
            None => notes.push((key.to_string(), 1)),
        }
        let text = notes
            .iter()
            .map(|(k, n)| if *n > 1 { format!("{k} ({n})") } else { k.clone() })
            .collect();
        lock(&self.snap).notes = text;
    }

    fn skip(&self, note: &str) {
        self.with(|s| s.skipped += 1);
        self.note(note);
    }

    fn fail(&self, note: &str) {
        self.with(|s| s.failed += 1);
        self.note(note);
    }

    /// May `name` be one segment on the destination (rule 1)?
    fn allowed(&self, name: &str) -> bool {
        self.ends().is_ok_and(|ends| crate::fs::name_allowed(ends.to.as_ref(), name))
    }
}

struct Shared {
    jobs: Mutex<Vec<Arc<Job>>>,
    /// Held while a finished file is put in place, across every transfer into one location
    /// (rule 5): one lock per destination, so a host that hangs holds up only its own.
    place: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Bumped on every change, for a view that polls.
    changes: AtomicU64,
    next_id: AtomicU64,
    done: Condvar,
}

/// The queue. Clones share it.
#[derive(Clone)]
pub struct Engine {
    shared: Arc<Shared>,
}

impl Default for Engine {
    fn default() -> Self {
        Engine {
            shared: Arc::new(Shared {
                jobs: Mutex::new(Vec::new()),
                place: Mutex::new(HashMap::new()),
                changes: AtomicU64::new(0),
                next_id: AtomicU64::new(1),
                done: Condvar::new(),
            }),
        }
    }
}

impl Engine {
    /// Queues copying `sources` (absolute paths on `from`) into folder `to_dir` on `to`.
    pub fn start(
        &self,
        from: Endpoint,
        sources: Vec<String>,
        to: Endpoint,
        to_dir: String,
        ask: Ask,
    ) -> u64 {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let label = match sources.as_slice() {
            [one] => {
                let name = from.fs.basename(one);
                if name.is_empty() { one.clone() } else { name }
            }
            many => format!("{} items", many.len()),
        };
        let snap = Snapshot {
            id,
            label,
            from_label: from.label.clone(),
            to_label: to.label.clone(),
            state: State::Queued,
            bytes_done: 0,
            bytes_total: None,
            files_done: 0,
            files_total: None,
            files_found: 0,
            skipped: 0,
            failed: 0,
            bytes_per_sec: 0.0,
            notes: Vec::new(),
            current: None,
            error: None,
        };
        let job = Arc::new(Job {
            id,
            from_id: from.id,
            to_id: to.id,
            ends: Mutex::new(Some(Ends { from: from.fs, to: to.fs, ask })),
            sources,
            to_dir,
            cancel: Arc::new(AtomicBool::new(false)),
            running: AtomicBool::new(false),
            snap: Mutex::new(snap),
            bytes: AtomicU64::new(0),
            apply_to_all: Mutex::new(None),
            asking: Mutex::new(()),
            notes: Mutex::new(Vec::new()),
            rate: Mutex::new((0, Instant::now())),
        });
        lock(&self.shared.jobs).push(job);
        self.changed();
        self.pump();
        id
    }

    /// Stops a transfer: a queued one never starts, a running one stops before its next request.
    /// What it already put in place stays; its part files go.
    pub fn cancel(&self, id: u64) {
        let job = lock(&self.shared.jobs).iter().find(|j| j.id == id).cloned();
        let Some(job) = job else { return };
        job.cancel.store(true, Ordering::Relaxed);
        let mut queued = false;
        job.with(|s| {
            queued = s.state == State::Queued;
            if !s.state.finished() {
                s.state = State::Cancelled;
                s.current = None;
            }
        });
        // A queued one never starts now (`pump` starts only what it sees queued): nothing will
        // release it but this. A running one lets go when its thread ends.
        if queued {
            job.release();
        }
        self.changed();
        self.wake();
        self.pump();
    }

    /// Stops every transfer, as [`Engine::cancel`]: the last one first, so none that waits takes the
    /// place of one just stopped.
    pub fn cancel_all(&self) {
        let jobs = lock(&self.shared.jobs).clone();
        jobs.iter().rev().for_each(|job| self.cancel(job.id));
    }

    /// Whether a transfer's thread runs, one that was cancelled and still clears away its part files
    /// too.
    pub fn is_running(&self) -> bool {
        lock(&self.shared.jobs).iter().any(|job| job.running.load(Ordering::Relaxed))
    }

    /// Wakes every [`Engine::wait`]: under the list's lock, so none misses it.
    fn wake(&self) {
        let _jobs = lock(&self.shared.jobs);
        self.shared.done.notify_all();
    }

    /// Takes the finished transfers off the list.
    pub fn clear_finished(&self) {
        lock(&self.shared.jobs).retain(|j| !lock(&j.snap).state.finished());
        self.changed();
    }

    /// Every transfer as its row shows it, the rates sampled now.
    pub fn snapshot(&self) -> Vec<Snapshot> {
        let jobs = lock(&self.shared.jobs).clone();
        jobs.iter()
            .map(|job| {
                let bytes = job.bytes.load(Ordering::Relaxed);
                let mut snap = lock(&job.snap).clone();
                snap.bytes_done = bytes;
                let mut rate = lock(&job.rate);
                let dt = rate.1.elapsed().as_secs_f64();
                if snap.state != State::Running {
                    snap.bytes_per_sec = 0.0;
                } else if dt >= 0.25 {
                    let now = bytes.saturating_sub(rate.0) as f64 / dt;
                    let smoothed = match snap.bytes_per_sec {
                        r if r > 0.0 => r * 0.6 + now * 0.4,
                        _ => now,
                    };
                    snap.bytes_per_sec = smoothed;
                    lock(&job.snap).bytes_per_sec = smoothed;
                    *rate = (bytes, Instant::now());
                }
                snap
            })
            .collect()
    }

    /// A number that moves whenever a transfer changed: a view polls it before it redraws.
    pub fn changes(&self) -> u64 {
        self.shared.changes.load(Ordering::Relaxed)
    }

    /// Blocks until transfer `id` is finished; its last snapshot.
    pub fn wait(&self, id: u64) -> Option<Snapshot> {
        let mut jobs = lock(&self.shared.jobs);
        loop {
            let job = jobs.iter().find(|j| j.id == id)?.clone();
            let snap = lock(&job.snap).clone();
            if snap.state.finished() && !job.running.load(Ordering::Relaxed) {
                let mut snap = snap;
                snap.bytes_done = job.bytes.load(Ordering::Relaxed);
                return Some(snap);
            }
            jobs = self.shared.done.wait(jobs).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn changed(&self) {
        self.shared.changes.fetch_add(1, Ordering::Relaxed);
    }

    /// Starts queued transfers while fewer than [`MAX_JOBS`] run.
    fn pump(&self) {
        let jobs = lock(&self.shared.jobs).clone();
        let running = jobs.iter().filter(|j| lock(&j.snap).state == State::Running).count();
        let mut free = MAX_JOBS.saturating_sub(running);
        for job in jobs {
            if free == 0 {
                break;
            }
            let start = {
                let mut s = lock(&job.snap);
                let queued = s.state == State::Queued;
                if queued {
                    s.state = State::Running;
                }
                queued
            };
            if !start {
                continue;
            }
            free -= 1;
            *lock(&job.rate) = (0, Instant::now());
            job.running.store(true, Ordering::Relaxed);
            let engine = self.clone();
            let spawned = thread::Builder::new().name("sftp-transfer".into()).spawn({
                let job = job.clone();
                move || {
                    engine.run(&job);
                    job.release();
                    job.running.store(false, Ordering::Relaxed);
                    engine.changed();
                    {
                        // Under the list's lock, so a `wait` between its look and its sleep
                        // cannot miss this.
                        let _jobs = lock(&engine.shared.jobs);
                        engine.shared.done.notify_all();
                    }
                    engine.pump();
                }
            });
            if spawned.is_err() {
                job.release();
                job.running.store(false, Ordering::Relaxed);
                job.with(|s| {
                    s.state = State::Failed;
                    s.error = Some("No thread for the transfer".into());
                });
            }
        }
        self.changed();
    }

    fn run(&self, job: &Arc<Job>) {
        let result = self.plan(job).and_then(|plan| {
            let files = plan.iter().filter(|p| !p.dir);
            // Sizes are the server's word: a lying one must not overflow the sum.
            let (count, bytes) =
                files.fold((0, 0u64), |(n, b), p| (n + 1, b.saturating_add(p.size)));
            job.with(|s| {
                s.files_total = Some(count);
                s.bytes_total = Some(bytes);
            });
            self.changed();
            self.execute(job, &plan)
        });
        job.with(|s| {
            s.current = None;
            if s.state.finished() {
                return; // cancelled or failed from outside meanwhile
            }
            match result {
                Ok(()) => s.state = State::Done,
                Err(_) if job.cancel.load(Ordering::Relaxed) && s.error.is_none() => {
                    s.state = State::Cancelled
                }
                Err(e) => {
                    s.state = State::Failed;
                    s.error.get_or_insert(e.message);
                }
            }
        });
    }

    // ---- the walk -----------------------------------------------------------------------------

    /// The sources walked into one flat list: folders (each before what is in it) and files.
    fn plan(&self, job: &Arc<Job>) -> Result<Vec<PlanItem>> {
        let from = job.ends()?.from;
        let mut out = Vec::new();
        let mut pending: VecDeque<(String, Vec<String>)> = VecDeque::new();
        let found = |out: &mut Vec<PlanItem>, item: PlanItem| {
            if !item.dir {
                job.with(|s| s.files_found += 1);
            }
            out.push(item);
        };
        // Whether a selected source is refused before anything asks the disk about it.
        let refused = |source: &String| -> Option<&'static str> {
            let name = from.basename(source);
            if name.is_empty() || !job.allowed(&name) {
                return Some("name");
            }
            let into_itself =
                job.from_id == job.to_id && is_inside(from.as_ref(), &job.to_dir, source, true);
            into_itself.then_some("into-itself")
        };
        // The stats of the selection sent together (a select-all of 500 files is 500 of them),
        // a link's target too; the results are used in the selection's order.
        type Looked = Result<Option<(crate::FsStat, Option<crate::FsStat>)>>;
        let looked: Vec<Looked> = parallel_map(&job.sources, WALK_CONCURRENCY, |source| {
            job.check()?;
            if refused(source).is_some() {
                return Ok(None);
            }
            let Some(st) = from.lstat(source)? else { return Ok(None) };
            let target = if st.kind == Kind::Link { from.stat(source)? } else { None };
            Ok(Some((st, target)))
        });
        for (source, looked) in job.sources.iter().zip(looked) {
            job.check()?;
            let name = from.basename(source);
            match refused(source) {
                Some("name") => {
                    job.skip("names not allowed on the destination");
                    continue;
                }
                Some(_) => {
                    job.fail("a folder cannot be copied into itself");
                    continue;
                }
                None => {}
            }
            let Some((st, target)) = looked? else {
                job.fail("sources that no longer exist");
                continue;
            };
            let item = |dir, size, st: &crate::FsStat| PlanItem {
                dir,
                src: source.clone(),
                rel: vec![name.clone()],
                size,
                mtime_ms: st.mtime_ms,
                mode: st.mode,
            };
            match st.kind {
                Kind::Dir => {
                    found(&mut out, item(true, 0, &st));
                    pending.push_back((source.clone(), vec![name.clone()]));
                }
                Kind::File => found(&mut out, item(false, st.size, &st)),
                Kind::Link => match target {
                    Some(t) if t.kind == Kind::File => found(&mut out, item(false, t.size, &t)),
                    Some(t) if t.kind == Kind::Dir => job.skip("links to folders (not followed)"),
                    _ => job.skip("broken links"),
                },
                Kind::Other => job.skip("special files (sockets, devices)"),
            }
        }
        self.changed();
        // Everything below the selection, several listings at a time. The first listing that
        // fails fails the walk.
        struct Walk {
            pending: VecDeque<(String, Vec<String>)>,
            out: Vec<PlanItem>,
            /// What `out` and every folder ever queued take ([`path_bytes`]).
            bytes: usize,
            active: usize,
            error: Option<Error>,
        }
        let bytes = out.iter().map(|i| path_bytes(&i.src, &i.rel)).sum::<usize>()
            + pending.iter().map(|(src, rel)| path_bytes(src, rel)).sum::<usize>();
        let walk = Mutex::new(Walk { pending, out, bytes, active: 0, error: None });
        let wake = Condvar::new();
        thread::scope(|scope| {
            for _ in 0..WALK_CONCURRENCY {
                scope.spawn(|| {
                    loop {
                        let (dir, rel) = {
                            let mut w = lock(&walk);
                            loop {
                                if w.error.is_some() || job.cancel.load(Ordering::Relaxed) {
                                    wake.notify_all();
                                    return;
                                }
                                if let Some(next) = w.pending.pop_front() {
                                    w.active += 1;
                                    break next;
                                }
                                if w.active == 0 {
                                    wake.notify_all();
                                    return;
                                }
                                w = wake.wait(w).unwrap_or_else(PoisonError::into_inner);
                            }
                        };
                        // Rule: a server's tree has a bottom here, and an end.
                        let listed = if rel.len() > crate::fs::MAX_DEPTH {
                            let rel = rel.join("/");
                            Err(Error::new(
                                ErrorKind::Failed,
                                format!("Folders nested too deep: {rel}"),
                            ))
                        } else {
                            self.list_one(job, &dir, &rel)
                        };
                        let mut w = lock(&walk);
                        w.active -= 1;
                        let listed = listed.and_then(|found| {
                            let (items, dirs) = &found;
                            let bytes = w.bytes
                                + items.iter().map(|i| path_bytes(&i.src, &i.rel)).sum::<usize>()
                                + dirs.iter().map(|(src, rel)| path_bytes(src, rel)).sum::<usize>();
                            if w.out.len() + items.len() > MAX_PLAN_ITEMS || bytes > MAX_PLAN_BYTES
                            {
                                Err(Error::new(ErrorKind::Failed, "Too many files in one transfer"))
                            } else {
                                w.bytes = bytes;
                                Ok(found)
                            }
                        });
                        match listed {
                            Ok((items, dirs)) => {
                                for item in items {
                                    if !item.dir {
                                        job.with(|s| s.files_found += 1);
                                    }
                                    w.out.push(item);
                                }
                                w.pending.extend(dirs);
                            }
                            Err(e) => {
                                w.error.get_or_insert(e);
                            }
                        }
                        self.changed();
                        wake.notify_all();
                    }
                });
            }
        });
        let walk = walk.into_inner().unwrap_or_else(PoisonError::into_inner);
        job.check()?;
        match walk.error {
            Some(e) => Err(e),
            None => Ok(walk.out),
        }
    }

    /// One folder's entries as plan items, and its subfolders still to list.
    #[allow(clippy::type_complexity)]
    fn list_one(
        &self,
        job: &Job,
        dir: &str,
        rel: &[String],
    ) -> Result<(Vec<PlanItem>, Vec<(String, Vec<String>)>)> {
        job.check()?;
        let from = job.ends()?.from;
        // No cap: a walk cut off at the listing limit copies part of a folder and says done.
        let listing = from.list(dir, usize::MAX)?;
        for _ in 0..listing.invalid {
            job.skip("names the source sent that cannot be used");
        }
        let (mut items, mut dirs) = (Vec::new(), Vec::new());
        for e in listing.entries {
            if !job.allowed(&e.name) {
                job.skip("names not allowed on the destination");
                continue;
            }
            let src = from.join(dir, &e.name);
            let mut child = rel.to_vec();
            child.push(e.name.clone());
            let item = |dir: bool| PlanItem {
                dir,
                src: src.clone(),
                rel: child.clone(),
                size: if dir { 0 } else { e.size },
                mtime_ms: e.mtime_ms,
                mode: e.mode,
            };
            match e.kind {
                Kind::Dir => {
                    items.push(item(true));
                    dirs.push((src.clone(), child.clone()));
                }
                Kind::File => items.push(item(false)),
                // Rule 3: not followed, to files neither.
                Kind::Link if e.link_to == Some(LinkTo::Broken) => job.skip("broken links"),
                Kind::Link => job.skip("links inside folders (not followed)"),
                Kind::Other => job.skip("special files (sockets, devices)"),
            }
        }
        Ok((items, dirs))
    }

    // ---- questions ----------------------------------------------------------------------------

    /// One question at a time per transfer; an answer for all settles the ones still waiting.
    fn resolve(&self, job: &Job, name: &str, dest: &str, is_dir: bool) -> Result<ConflictAction> {
        let _turn = lock(&job.asking);
        job.check()?;
        if let Some(all) = *lock(&job.apply_to_all) {
            return Ok(all);
        }
        let question = Question {
            transfer: job.id,
            name: name.into(),
            dest: dest.into(),
            is_dir,
            cancelled: job.cancel.clone(),
        };
        let ask = job.ends()?.ask;
        let (action, for_all) = ask(question);
        job.check()?;
        if action == ConflictAction::Cancel {
            job.cancel.store(true, Ordering::Relaxed);
            return Err(cancelled());
        }
        if for_all {
            *lock(&job.apply_to_all) = Some(action);
        }
        Ok(action)
    }

    // ---- folders and files --------------------------------------------------------------------

    fn execute(&self, job: &Arc<Job>, plan: &[PlanItem]) -> Result<()> {
        let to = job.ends()?.to;
        let root = to.normalize(&job.to_dir);
        match to.stat(&root)? {
            Some(st) if st.kind == Kind::Dir => {}
            _ => {
                let message = format!("The destination folder does not exist: {root}");
                return Err(Error::new(ErrorKind::NotFound, message));
            }
        }
        let place = Places::new(job.clone(), to.clone(), root);
        // Folders first, one level at a time: where a folder goes depends only on the levels above.
        let mut levels: Vec<Vec<&PlanItem>> = Vec::new();
        for item in plan.iter().filter(|p| p.dir) {
            let depth = item.rel.len();
            if levels.len() < depth {
                levels.resize(depth, Vec::new());
            }
            levels[depth - 1].push(item);
        }
        for level in &levels {
            job.check()?;
            // Two passes. The first makes, several at a time, only the folders whose name is
            // plainly theirs; anything that needs a decision is left for the second, one at a time
            // in plan order. A decision can invent a name (`a` kept as `a (1)`) that a real sibling
            // `a (1)` made at the same moment would find on disk and merge into unseen.
            let mut groups: Vec<Vec<&PlanItem>> = Vec::new();
            let mut index: HashMap<String, usize> = HashMap::new(); // group key -> its group
            for item in level {
                let Some(dest) = place.dest_for(&item.rel)? else { continue };
                let i = *index.entry(place.group_key(&dest)).or_insert(groups.len());
                if i == groups.len() {
                    groups.push(Vec::new());
                }
                groups[i].push(item);
            }
            let deferred: Mutex<Vec<&PlanItem>> = Mutex::new(Vec::new());
            let queue = Mutex::new(groups.into_iter());
            let first: Mutex<Option<Error>> = Mutex::new(None);
            thread::scope(|scope| {
                for _ in 0..WALK_CONCURRENCY {
                    scope.spawn(|| {
                        loop {
                            if lock(&first).is_some() || job.cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            let Some(group) = lock(&queue).next() else { return };
                            for (i, item) in group.iter().enumerate() {
                                match self.settle(&place, item, false) {
                                    Ok(Settled::Done) => {}
                                    Ok(Settled::Deferred) => {
                                        lock(&deferred).extend(&group[i..]);
                                        break;
                                    }
                                    Err(e) => {
                                        lock(&first).get_or_insert(e);
                                        return;
                                    }
                                }
                            }
                        }
                    });
                }
            });
            if let Some(e) = first.into_inner().unwrap_or_else(PoisonError::into_inner) {
                if !job.cancel.swap(true, Ordering::Relaxed) {
                    job.with(|s| s.error = Some(e.message.clone()));
                }
                return Err(e);
            }
            let deferred = deferred.into_inner().unwrap_or_else(PoisonError::into_inner);
            for item in level.iter().filter(|i| deferred.iter().any(|d| std::ptr::eq(*d, **i))) {
                self.settle(&place, item, true)?;
            }
        }
        // Then the files, several at a time. One that fails is counted; a lost connection ends
        // the transfer.
        let files: Vec<&PlanItem> = plan.iter().filter(|p| !p.dir).collect();
        let next = Mutex::new(files.into_iter());
        let fatal: Mutex<Option<Error>> = Mutex::new(None);
        thread::scope(|scope| {
            for _ in 0..FILES_PER_JOB {
                scope.spawn(|| {
                    loop {
                        if lock(&fatal).is_some() || job.cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let Some(item) = lock(&next).next() else { return };
                        match self.copy_one(&place, item) {
                            Ok(()) => {}
                            Err(_) if job.cancel.load(Ordering::Relaxed) => return,
                            Err(e) if e.kind == ErrorKind::Disconnected => {
                                job.with(|s| s.error = Some(e.message.clone()));
                                job.cancel.store(true, Ordering::Relaxed);
                                lock(&fatal).get_or_insert(e);
                                return;
                            }
                            Err(e) => {
                                let note = match e.kind {
                                    ErrorKind::Permission => "permission denied",
                                    _ if e.message == TOO_LARGE => "files larger than listed",
                                    _ => "files that failed to copy",
                                };
                                job.fail(note);
                            }
                        }
                        self.changed();
                    }
                });
            }
        });
        if let Some(e) = fatal.into_inner().unwrap_or_else(PoisonError::into_inner) {
            return Err(e);
        }
        job.check()
    }

    fn settle(&self, place: &Places, item: &PlanItem, may_decide: bool) -> Result<Settled> {
        for _ in 0..ROUNDS {
            match self.make_dir(place, item, may_decide)? {
                Made::Retry => continue,
                Made::Done => return Ok(Settled::Done),
                Made::Defer => return Ok(Settled::Deferred),
            }
        }
        let rel = item.rel.join("/");
        Err(Error::new(ErrorKind::Failed, format!("Could not create the folder {rel}")))
    }

    fn make_dir(&self, place: &Places, item: &PlanItem, may_decide: bool) -> Result<Made> {
        let job = &place.job;
        let to = &place.to;
        job.check()?;
        let Some(dest) = place.dest_for(&item.rel)? else { return Ok(Made::Done) };
        job.with(|s| s.current = Some(item.rel.join("/")));
        self.changed();
        let key = item.rel.join("/");
        let Some(existing) = to.lstat(&dest)? else {
            if !place.mkdir_if_free(&dest)? {
                return Ok(Made::Retry);
            }
            place.created(&dest, &key);
            return Ok(Made::Done);
        };
        let twin = existing.kind == Kind::Dir
            && (place.made_by_other(&dest, &key) || place.aliased_twin(&dest, &key)?);
        if existing.kind == Kind::Dir && !twin {
            return Ok(Made::Done); // a folder that was there: merged into
        }
        if !may_decide {
            return Ok(Made::Defer);
        }
        let name = item.rel.last().cloned().unwrap_or_default();
        // The question names what is in the way: a folder's Replace merges, a file's deletes it.
        match self.resolve(job, &name, &dest, existing.kind == Kind::Dir)? {
            ConflictAction::Skip => {
                lock(&place.skipped).insert(key);
                job.with(|s| s.skipped += 1);
                Ok(Made::Done)
            }
            // A folder is never replaced wholesale: merged into.
            ConflictAction::Replace if existing.kind == Kind::Dir => Ok(Made::Done),
            ConflictAction::Replace => {
                job.check()?;
                to.unlink(&dest)?; // a file or a link in the way: the link itself
                if !place.mkdir_if_free(&dest)? {
                    return Ok(Made::Retry);
                }
                place.created(&dest, &key);
                Ok(Made::Done)
            }
            ConflictAction::Cancel => Err(cancelled()),
            ConflictAction::KeepBoth => {
                let parent = to.parent(&dest);
                for _ in 0..ROUNDS {
                    let taken = place.taken_in(&parent)?;
                    let fresh =
                        keep_both_name(&name, true, |n| taken.contains(&place.group_key(n)));
                    // The counter makes the name longer: the destination's rule again.
                    let Some(fresh) = fresh.filter(|f| job.allowed(f)) else {
                        lock(&place.skipped).insert(key);
                        job.fail("names too long to keep both");
                        return Ok(Made::Done);
                    };
                    let fresh_path = to.join(&parent, &fresh);
                    if !place.mkdir_if_free(&fresh_path)? {
                        continue; // taken meanwhile: list again
                    }
                    lock(&place.renamed).insert(key.clone(), fresh);
                    place.created(&fresh_path, &key);
                    return Ok(Made::Done);
                }
                Err(Error::new(ErrorKind::Failed, format!("Could not find a free name for {name}")))
            }
        }
    }

    /// One file, into a part file next to its destination, then put in place.
    fn copy_one(&self, place: &Places, item: &PlanItem) -> Result<()> {
        let job = &place.job;
        let from = job.ends()?.from;
        let to = &place.to;
        let unplanned = || {
            job.with(|s| s.bytes_total = s.bytes_total.map(|t| t.saturating_sub(item.size)));
        };
        let Some(dest) = place.dest_for(&item.rel)? else {
            job.with(|s| s.skipped += 1);
            unplanned();
            return Ok(());
        };
        let name = item.rel.last().cloned().unwrap_or_default();
        // The same file on the same side: nothing to copy (rule 4).
        if job.from_id == job.to_id
            && is_inside(to.as_ref(), &dest, &item.src, true)
            && is_inside(to.as_ref(), &item.src, &dest, true)
        {
            job.skip("files copied onto themselves (left as they are)");
            unplanned();
            return Ok(());
        }
        let mut action = None;
        if let Some(existing) = to.lstat(&dest)? {
            let decided = self.resolve(job, &name, &dest, existing.kind == Kind::Dir)?;
            match decided {
                ConflictAction::Skip => {
                    job.with(|s| s.skipped += 1);
                    unplanned();
                    return Ok(());
                }
                ConflictAction::Replace if existing.kind == Kind::Dir => {
                    job.fail("files that would replace a folder");
                    unplanned();
                    return Ok(());
                }
                _ => action = Some(decided),
            }
        }
        job.with(|s| s.current = Some(item.rel.join("/")));
        self.changed();
        let parent = to.parent(&dest);
        // The part file has the source's permission bits, group and other write taken off, from
        // its first moment: a private key (0600) is never readable by others, not even while it
        // is copied. The owner always reads and writes it (a copy of a read-only file is still
        // the user's to edit). Where the source has none to give (Windows), the side's default.
        let mode = item.mode.map(|m| (m & 0o777 & !0o022) | 0o600);
        let mut read = from.open_read(&item.src)?;
        let (temp, mut write) = create_part(to.as_ref(), &parent, mode)?;
        let copied = AtomicU64::new(0);
        let drop_temp = || {
            let _ = to.unlink(&temp);
            job.bytes.fetch_sub(copied.load(Ordering::Relaxed), Ordering::Relaxed);
        };
        let limit = item.size.saturating_add(GROWTH_MARGIN);
        let streamed = (|| -> Result<()> {
            while let Some(chunk) = read.next_chunk()? {
                job.check()?;
                if copied.load(Ordering::Relaxed) + chunk.len() as u64 > limit {
                    return Err(Error::new(ErrorKind::Failed, TOO_LARGE));
                }
                write.write(&chunk)?;
                copied.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                job.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                self.changed();
            }
            // The source's time goes onto the open file: a read-only one could not be opened
            // again for it.
            write.finish(item.mtime_ms).map(drop)
        })();
        if let Err(e) = streamed {
            drop_temp();
            return Err(e);
        }
        if let Err(e) = self.place(place, &temp, &dest, &name, &parent, &mut action) {
            // A Replace that removed the old file and could not rename the new one: the part
            // file is the only copy left. It stays, and the notes say where. The Replace may have
            // been answered only as the file was put in place.
            let only_copy = action == Some(ConflictAction::Replace)
                && to.lstat(&dest).ok().flatten().is_none()
                && to.lstat(&temp).ok().flatten().is_some();
            if only_copy {
                job.note(&format!("kept as {temp} (the old file was removed)"));
            } else {
                drop_temp();
            }
            return Err(e);
        }
        job.with(|s| s.current = None);
        Ok(())
    }

    /// Puts a finished part file at `dest`, the name checked again under the lock (rule 5). `decided`:
    /// what was answered about a file there, and what it was last when this ends.
    fn place(
        &self,
        place: &Places,
        temp: &str,
        dest: &str,
        name: &str,
        parent: &str,
        decided: &mut Option<ConflictAction>,
    ) -> Result<()> {
        let job = &place.job;
        let fs = &place.to;
        let mut target = dest.to_string();
        // `rename` IS the check: every side refuses a taken name with `Exists`, inside the lock.
        let rename_if_free = |to: &str| -> Result<bool> {
            match fs.rename(temp, to) {
                Ok(()) => Ok(true),
                Err(e) if e.kind == ErrorKind::Exists => Ok(false),
                Err(e) => Err(e),
            }
        };
        enum Outcome {
            Placed,
            Ask,
            Dir,
            TooLong,
        }
        for _ in 0..ROUNDS {
            job.check()?;
            let outcome = {
                let gate = lock(&self.shared.place).entry(job.to_id.clone()).or_default().clone();
                let _held = lock(&gate);
                let outcome = match *decided {
                    Some(ConflictAction::Replace) => match fs.lstat(&target)? {
                        None => {
                            fs.rename(temp, &target)?;
                            Outcome::Placed
                        }
                        Some(st) if st.kind == Kind::Dir => Outcome::Dir,
                        Some(_) => {
                            fs.rename_replacing(temp, &target)?;
                            Outcome::Placed
                        }
                    },
                    _ if rename_if_free(&target)? => Outcome::Placed,
                    Some(ConflictAction::KeepBoth) => {
                        match place.fresh_name(parent, name)?.filter(|f| job.allowed(f)) {
                            None => Outcome::TooLong,
                            Some(fresh) => {
                                target = fs.join(parent, &fresh);
                                if rename_if_free(&target)? {
                                    Outcome::Placed
                                } else {
                                    lock(&place.taken).remove(parent); // out of date: list again
                                    Outcome::Ask
                                }
                            }
                        }
                    }
                    // Something took the name after the look that saw it free (a case twin,
                    // another worker, another transfer): nothing was decided about it, so ask.
                    _ => Outcome::Ask,
                };
                if let Outcome::Placed = outcome {
                    place.placed(parent, &fs.basename(&target));
                }
                outcome
            };
            match outcome {
                Outcome::Placed => {
                    job.with(|s| s.files_done += 1);
                    self.changed();
                    return Ok(());
                }
                Outcome::Dir => {
                    let _ = fs.unlink(temp);
                    job.fail("files that would replace a folder");
                    return Ok(());
                }
                Outcome::TooLong => {
                    let _ = fs.unlink(temp);
                    job.fail("names too long to keep both");
                    return Ok(());
                }
                Outcome::Ask => {}
            }
            if *decided == Some(ConflictAction::KeepBoth) && target != dest {
                continue; // the fresh name was taken: the next one
            }
            let existing = fs.lstat(&target)?;
            let is_dir = existing.is_some_and(|s| s.kind == Kind::Dir);
            let answer = self.resolve(job, &fs.basename(&target), &target, is_dir);
            match answer {
                Err(e) => {
                    let _ = fs.unlink(temp);
                    return Err(e);
                }
                Ok(ConflictAction::Skip) => {
                    let _ = fs.unlink(temp);
                    job.with(|s| s.skipped += 1);
                    return Ok(());
                }
                Ok(other) => *decided = Some(other),
            }
        }
        Err(Error::new(ErrorKind::Failed, format!("Could not find a free name for {name}")))
    }
}

/// `f` over `items`, at most `n` at a time, the results in the order of `items`.
fn parallel_map<T: Sync, R: Send>(items: &[T], n: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicU64::new(0);
    let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    thread::scope(|scope| {
        for _ in 0..n.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed) as usize;
                    let Some(item) = items.get(i) else { return };
                    let r = f(item);
                    lock(&out)[i] = Some(r);
                }
            });
        }
    });
    let out = out.into_inner().unwrap_or_else(PoisonError::into_inner);
    out.into_iter().map(|r| r.expect("every item was mapped")).collect()
}

enum Made {
    Done,
    Retry,
    Defer,
}

enum Settled {
    Done,
    Deferred,
}

/// Where a transfer's items go: the folders it renamed or skipped, which folder made which.
struct Places {
    job: Arc<Job>,
    to: Arc<dyn Fs>,
    root: String,
    /// A folder kept as "a (1)" takes everything below it along: by the folder's rel path.
    renamed: Mutex<HashMap<String, String>>,
    /// Folders skipped: everything below them is too.
    skipped: Mutex<HashSet<String>>,
    /// Which source folder made each destination folder in THIS transfer (by fold key), and the
    /// makers per group key.
    created_by: Mutex<HashMap<String, String>>,
    created_in_group: Mutex<HashMap<String, HashSet<String>>>,
    /// The names taken per destination folder, by group key, for a file's Keep both.
    taken: Mutex<HashMap<String, HashSet<String>>>,
}

impl Places {
    fn new(job: Arc<Job>, to: Arc<dyn Fs>, root: String) -> Places {
        Places {
            job,
            to,
            root,
            renamed: Mutex::default(),
            skipped: Mutex::default(),
            created_by: Mutex::default(),
            created_in_group: Mutex::default(),
            taken: Mutex::default(),
        }
    }

    fn fold_key(&self, p: &str) -> String {
        if self.to.folds_case() { p.to_lowercase() } else { p.to_string() }
    }

    /// Coarser than [`Places::fold_key`] on purpose: a host may fold case (or Unicode
    /// normalization, macOS) without this side knowing, so names that could land on one folder
    /// there are grouped, and made one after the other.
    fn group_key(&self, p: &str) -> String {
        let folded = self.fold_key(p);
        let nfc = ComposingNormalizerBorrowed::new_nfc().normalize(&folded);
        nfc.to_uppercase().to_lowercase()
    }

    /// The destination of `rel`; `None` below a skipped folder. Rule 2 checked.
    fn dest_for(&self, rel: &[String]) -> Result<Option<String>> {
        let mut p = self.root.clone();
        let renamed = lock(&self.renamed);
        let skipped = lock(&self.skipped);
        for i in 0..rel.len() {
            let key = rel[..=i].join("/");
            if skipped.contains(&key) {
                return Ok(None);
            }
            let seg = renamed.get(&key).map_or(rel[i].as_str(), String::as_str);
            p = self.to.join(&p, seg);
        }
        if !is_inside(self.to.as_ref(), &p, &self.root, false) {
            let message = format!("Refusing a destination outside the target folder: {p}");
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        Ok(Some(p))
    }

    /// The names taken in `dir`, by group key.
    fn taken_in(&self, dir: &str) -> Result<HashSet<String>> {
        let listing = self.to.list(dir, usize::MAX)?;
        Ok(listing.entries.iter().map(|e| self.group_key(&e.name)).collect())
    }

    /// A Keep both name for the file `name` in `dir`. `dir` is listed once per transfer, not once
    /// per file (5,000 files kept both: 5,000 listings, every worker waiting on the place lock);
    /// [`Places::placed`] keeps that list current, and a name it saw free that was not drops it.
    fn fresh_name(&self, dir: &str, name: &str) -> Result<Option<String>> {
        let mut cache = lock(&self.taken);
        if !cache.contains_key(dir) {
            let taken = self.taken_in(dir)?;
            cache.insert(dir.to_string(), taken);
        }
        let taken = &cache[dir];
        Ok(keep_both_name(name, false, |n| taken.contains(&self.group_key(n))))
    }

    /// A file just took `name` in `dir`, under the place lock.
    fn placed(&self, dir: &str, name: &str) {
        if let Some(taken) = lock(&self.taken).get_mut(dir) {
            taken.insert(self.group_key(name));
        }
    }

    /// `mkdir`, false when the name was taken first (a mkdir never replaces anything).
    fn mkdir_if_free(&self, p: &str) -> Result<bool> {
        self.job.check()?;
        match self.to.mkdir(p) {
            Ok(()) => Ok(true),
            Err(e) if e.kind == ErrorKind::Exists => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn created(&self, p: &str, key: &str) {
        lock(&self.created_by).insert(self.fold_key(p), key.to_string());
        let mut groups = lock(&self.created_in_group);
        groups.entry(self.group_key(p)).or_default().insert(key.to_string());
    }

    /// Another source folder of this transfer made the folder at `dest`.
    fn made_by_other(&self, dest: &str, key: &str) -> bool {
        lock(&self.created_by).get(&self.fold_key(dest)).is_some_and(|k| k != key)
    }

    /// A folder at `dest` this transfer did not make by that name: one that was there, or the
    /// folder ANOTHER source folder just made, seen through a host's case folding. Only the second
    /// is a twin. A folder that is really there is listed under exactly the name asked for; an
    /// alias is not. Listed only when this transfer made a folder in the same group.
    fn aliased_twin(&self, dest: &str, key: &str) -> Result<bool> {
        let others = lock(&self.created_in_group)
            .get(&self.group_key(dest))
            .is_some_and(|makers| makers.iter().any(|k| k != key));
        if !others {
            return Ok(false);
        }
        self.job.check()?;
        let name = self.to.basename(dest);
        let listing = self.to.list(&self.to.parent(dest), usize::MAX)?;
        Ok(!listing.entries.iter().any(|e| e.name == name))
    }
}

/// A new part file in `parent`, opened only where nothing is: an entry already at the name (a link
/// planted in a shared folder, a tag guessed from the clock) is never written through or emptied,
/// and the next tag is tried.
fn create_part(
    to: &dyn Fs,
    parent: &str,
    mode: Option<u32>,
) -> Result<(String, Box<dyn WriteFile>)> {
    for _ in 0..ROUNDS {
        let temp = to.join(parent, &format!("{}{}", names::PART_PREFIX, random_tag()));
        match to.create_new(&temp, mode) {
            Ok(write) => return Ok((temp, write)),
            // SFTP v3 has no status for a taken name, so the look tells.
            Err(_) if matches!(to.lstat(&temp), Ok(Some(_))) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(Error::new(ErrorKind::Failed, format!("Could not create a part file in {parent}")))
}

/// Eight random letters and digits for a part file's name.
pub(crate) fn random_tag() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 8];
    if getrandom::getrandom(&mut bytes).is_err() {
        // No randomness: the time still keeps two part files apart.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = (nanos as u64).to_le_bytes();
    }
    bytes.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect()
}
