//! The memory notes' round (#280, #846): two devices on one fake server, each with its own Claude
//! profile folder on a temp disk and the real readers and writers of `trunkr_pulse`. One test per
//! acceptance line of #846, named after it.

use super::*;
use crate::memory::{Payload, conflict_name};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use trunkr_core::path_links::{set_path_link, ws_link_key};
use trunkr_pulse::memory::sync::{self as folders, Found, MemoryFolder, ReadBucket, Wait};
use trunkr_pulse::memory::{Profile, mangle_project_dir};

/// The memory folders of one device: its own Claude profiles, and Claude Code at work between a
/// round's read and its write.
struct Disk {
    profiles: Vec<Profile>,
    /// Runs once, right after a round read a folder.
    after_read: Mutex<Option<Hook>>,
}

impl MemoryDisk for Disk {
    fn profiles(&self, _: &Config) -> Vec<Profile> {
        self.profiles.clone()
    }
    fn home(&self) -> String {
        String::new()
    }
    fn read(&self, dir: &Path) -> io::Result<ReadBucket> {
        let read = folders::read_bucket(dir);
        let hook = self.after_read.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        read
    }
}

/// The temp folder's real path: macOS's lies behind the link `/var`, which would make it wait.
fn real(tmp: &tempfile::TempDir) -> PathBuf {
    let real = tmp.path().canonicalize().unwrap();
    let verbatim = real.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from);
    verbatim.unwrap_or(real)
}

/// A checkout: a folder with a `.git` folder, so no repository around the temp folder counts.
fn checkout(at: &Path) -> PathBuf {
    fs::create_dir_all(at.join(".git").join("worktrees")).unwrap();
    at.to_path_buf()
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Claude Code's memory folder for `checkout` in `profile`, made as Claude Code makes it.
fn claude_made(profile: &Profile, checkout: &Path) -> PathBuf {
    let dir = profile.root.join("projects").join(mangle_project_dir(&text(checkout)));
    let dir = dir.join("memory");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A device with memory sync on for the workspace `w1` ("App" at `app`).
struct Mem {
    d: Device,
    disk: Arc<Disk>,
    /// System's memory folder of `app` on this device.
    dir: PathBuf,
}

fn profile(root: &Path, id: &str) -> Profile {
    Profile { id: id.into(), label: id.into(), root: root.join("claude").join(id) }
}

fn mem_device(server: &Arc<Server>, clock: &Arc<AtomicU64>, root: &Path, app: &Path) -> Mem {
    let mut config = base_config("ocean");
    config["workspaces"] = json!([{ "id": "w1", "name": "App", "rootCwd": text(app) }]);
    let d = device_with(server, clock, config, "D", None);
    let profiles = vec![profile(root, "default")];
    let dir = claude_made(&profiles[0], app);
    let disk = Arc::new(Disk { profiles, after_read: Mutex::default() });
    let mut deps = d.deps.clone();
    deps.memory = Some(disk.clone());
    let mgr = Arc::new(SyncManager::new(deps.clone()));
    mgr.set_account(Some(ACCOUNT));
    let m = Mem { d: Device { mgr, deps, ..d }, disk, dir };
    m.switch("ws:w1", true);
    m
}

impl Mem {
    fn switch(&self, key: &str, on: bool) {
        let next = set_memory_sync(&self.d.config(), ACCOUNT, key, on);
        *self.d.cfg.lock().unwrap() = next;
    }
    fn sync(&self) {
        self.d.mgr.sync_now();
    }
    fn memory(&self) -> MemoryState {
        self.d.mgr.state().memory.expect("a memory round ran")
    }
    fn problem(&self) -> Option<MemoryProblem> {
        self.memory().problem
    }
    fn note(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.dir.join(name)).ok()
    }
    fn index(&self) -> String {
        fs::read_to_string(self.dir.join("MEMORY.md")).unwrap_or_default()
    }
    /// The notes in its folder, by name.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".md") && n != "MEMORY.md")
            .collect();
        names.sort();
        names
    }
}

/// Claude Code writes a note and its row, as it does.
fn claude_writes(dir: &Path, name: &str, body: &str) {
    let stem = name.trim_end_matches(".md");
    let note = format!("---\nname: {stem}\ndescription: about {stem}\ntype: user\n---\n{body}\n");
    fs::write(dir.join(name), note).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default();
    let row = format!("- [{stem}]({name}) — about {stem}");
    if !index.contains(&row) {
        fs::write(dir.join("MEMORY.md"), format!("{index}{row}\n")).unwrap();
    }
}

/// Claude Code deletes a note and its row.
fn claude_deletes(dir: &Path, name: &str) {
    fs::remove_file(dir.join(name)).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default();
    let kept: String = index
        .lines()
        .filter(|l| !l.contains(&format!("({name})")))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(dir.join("MEMORY.md"), kept).unwrap();
}

/// The notes the server holds now, opened with the passphrase.
fn on_server(s: &Server, pass: &str) -> Payload {
    let (text, _) = s.peek().expect("a vault on the server");
    let env: Value = serde_json::from_str(&text).unwrap();
    let vmk = vault::unlock_with_passphrase(&env, pass).unwrap();
    let (notes, _) = s.memory.lock().unwrap().clone().expect("notes on the server");
    let notes: Value = serde_json::from_str(&notes.expect("a named row")).unwrap();
    let plain = vault::open_memory(&notes, &env, &vmk).unwrap();
    Payload::parse(&serde_json::from_slice(&plain).unwrap()).unwrap()
}

fn server_names(s: &Server, pass: &str) -> Vec<String> {
    let notes = on_server(s, pass).notes("ws:w1", "default");
    notes.iter().filter(|(_, v)| v.get("text").is_some()).map(|(n, _)| n.clone()).collect()
}

/// Two devices of one account with memory sync on for `w1`: A set sync up, B unlocked it.
struct Pair {
    _tmp: tempfile::TempDir,
    s: Arc<Server>,
    a: Mem,
    b: Mem,
    app: PathBuf,
    base: PathBuf,
}

fn pair() -> Pair {
    pair_clock().0
}

/// [`pair`] with the clock both devices read.
fn pair_clock() -> (Pair, Arc<AtomicU64>) {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let app = checkout(&base.join("code").join("app"));
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = mem_device(&s, &c, &base.join("A"), &app);
    let b = mem_device(&s, &c, &base.join("B"), &app);
    (Pair { _tmp: tmp, s, a, b, app, base }, c)
}

/// Every text in the device's memory folder, joined: where a version is kept, under its name or
/// as a copy.
fn all_texts(m: &Mem) -> String {
    m.names().iter().map(|n| m.note(n).unwrap()).collect()
}

impl Pair {
    /// Sync set up on A, unlocked on B, each synced once.
    fn start(&self) {
        setup(&self.a.d, PASS);
        assert!(self.b.d.mgr.unlock(PASS, Secret::Passphrase));
        self.b.sync();
        self.a.sync();
    }
}

#[test]
fn when_claude_code_writes_a_note_on_one_device_it_is_on_the_other_with_its_row() {
    let p = pair();
    claude_writes(&p.a.dir, "user_role.md", "A data engineer.");
    p.start();
    assert_eq!(p.b.note("user_role.md"), p.a.note("user_role.md"));
    assert!(
        p.b.index().contains("- [user_role](user_role.md) — about user_role"),
        "{}",
        p.b.index()
    );
    assert_eq!(p.b.problem(), None);
    // Named on the Sync page.
    assert_eq!(p.b.memory().arrived, ["user_role.md"]);
    assert_eq!((p.b.memory().notes, p.b.memory().workspaces), (1, 1));
    // The next rounds are idle: nothing more is pushed.
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    p.b.sync();
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts);
}

#[test]
fn when_a_note_is_changed_on_one_device_the_other_gets_the_change() {
    let p = pair();
    claude_writes(&p.a.dir, "role.md", "First.");
    p.start();
    claude_writes(&p.b.dir, "role.md", "Changed on B.");
    p.b.sync();
    p.a.sync();
    assert!(p.a.note("role.md").unwrap().contains("Changed on B."));
    assert_eq!(p.a.names(), ["role.md"]);
}

#[test]
fn when_a_note_is_deleted_on_one_device_it_goes_on_the_other_too() {
    let p = pair();
    claude_writes(&p.a.dir, "old.md", "Old idea.");
    claude_writes(&p.a.dir, "keep.md", "Kept.");
    p.start();
    assert_eq!(p.b.names(), ["keep.md", "old.md"]);
    claude_deletes(&p.a.dir, "old.md");
    p.a.sync();
    p.b.sync();
    assert_eq!(p.b.names(), ["keep.md"]);
    assert!(!p.b.index().contains("old.md"), "{}", p.b.index());
    // And it does not come back from the device that had it.
    p.b.sync();
    p.a.sync();
    assert_eq!(
        (p.a.names(), p.b.names()),
        (vec!["keep.md".to_owned()], vec!["keep.md".to_owned()])
    );
}

#[test]
fn when_a_device_switches_memory_sync_on_both_sides_notes_are_joined_and_none_deleted() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "From A.");
    claude_writes(&p.a.dir, "both.md", "A's version.");
    p.b.switch("ws:w1", false);
    claude_writes(&p.b.dir, "b.md", "From B.");
    claude_writes(&p.b.dir, "both.md", "B's version.");
    p.start();
    assert_eq!(p.b.names(), ["b.md", "both.md"], "off, B neither took nor sent");
    let theirs = p.a.note("both.md").unwrap();
    let mine = p.b.note("both.md").unwrap();
    p.b.switch("ws:w1", true);
    p.b.sync();
    p.a.sync();
    // Two texts with no common one: the server's keeps the name, B's is the copy beside it.
    let copy = conflict_name("both.md", &mine);
    for m in [&p.a, &p.b] {
        assert_eq!(m.names(), ["a.md", "b.md", copy.as_str(), "both.md"]);
        assert_eq!(m.note("both.md").unwrap(), theirs);
        assert!(m.note(&copy).unwrap().contains("B's version."));
        assert!(m.note("a.md").unwrap().contains("From A."));
        assert!(m.note("b.md").unwrap().contains("From B."));
    }
}

#[test]
fn when_the_same_lines_were_changed_on_two_devices_both_are_kept_with_a_copy_that_asks_to_merge() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Ship on Monday.");
    p.start();
    claude_writes(&p.a.dir, "plan.md", "Ship on Tuesday.");
    claude_writes(&p.b.dir, "plan.md", "Ship on Friday.");
    p.a.sync();
    p.b.sync();
    p.a.sync();
    for m in [&p.a, &p.b] {
        let names = m.names();
        assert_eq!(names.len(), 2, "{names:?}");
        let copy = names.iter().find(|n| n.contains("-conflict-")).expect("a copy");
        let texts: Vec<String> = names.iter().map(|n| m.note(n).unwrap()).collect();
        assert!(
            texts.iter().any(|t| t.contains("Tuesday"))
                && texts.iter().any(|t| t.contains("Friday"))
        );
        let row = m.index().lines().find(|l| l.contains(copy.as_str())).map(str::to_owned);
        assert!(row.as_deref().is_some_and(|r| r.contains("merge it there")), "{}", m.index());
        assert!(m.note(copy).unwrap().contains("merge it there"));
    }
    assert_eq!(p.a.names(), p.b.names());
    // Synced again and again: still one copy.
    for _ in 0..2 {
        p.a.sync();
        p.b.sync();
    }
    assert_eq!(p.a.names().len(), 2);
    assert_eq!(p.b.names().len(), 2);
    assert!(!p.b.memory().copies.is_empty());
}

#[test]
fn when_claude_code_changes_a_note_while_a_sync_writes_its_version_is_kept_and_syncs_next() {
    let p = pair();
    let lines = |first: &str, last: &str| format!("{first}\ntwo\nthree\nfour\n{last}");
    claude_writes(&p.a.dir, "notes.md", &lines("line one", "line five"));
    p.start();
    claude_writes(&p.a.dir, "notes.md", &lines("line one, from A", "line five"));
    p.a.sync();
    // B's Claude Code writes the same note between the round's read and its write.
    let dir = p.b.dir.clone();
    let claudes = lines("line one", "line three, from B's Claude");
    *p.b.disk.after_read.lock().unwrap() = Some(Box::new(move || {
        claude_writes(&dir, "notes.md", &claudes);
    }));
    p.b.sync();
    let b = p.b.note("notes.md").unwrap();
    assert!(b.contains("from B's Claude") && !b.contains("from A"), "kept as Claude wrote it: {b}");
    // The next round merges both and sends them on.
    p.b.sync();
    p.a.sync();
    for m in [&p.a, &p.b] {
        let t = m.note("notes.md").unwrap();
        assert!(t.contains("line one, from A") && t.contains("line three, from B's Claude"), "{t}");
        assert_eq!(m.names(), ["notes.md"]);
    }
}

#[test]
fn when_the_memory_folder_is_missing_or_made_again_nothing_is_deleted_elsewhere() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    claude_writes(&p.a.dir, "b.md", "B.");
    p.start();
    fs::remove_dir_all(&p.b.dir).unwrap();
    p.b.sync();
    assert_eq!(p.b.memory().waits.len(), 1, "it waits for Claude Code");
    p.a.sync();
    assert_eq!(p.a.names(), ["a.md", "b.md"]);
    assert_eq!(server_names(&p.s, PASS), ["a.md", "b.md"]);
    // Claude Code makes it again: the vault's notes are written back there.
    fs::create_dir_all(&p.b.dir).unwrap();
    p.b.sync();
    assert_eq!(p.b.names(), ["a.md", "b.md"]);
    assert!(p.b.memory().waits.is_empty());
    p.a.sync();
    assert_eq!(p.a.names(), ["a.md", "b.md"]);
}

#[test]
fn when_the_memory_folder_was_wiped_and_made_again_its_empty_folder_deletes_nothing() {
    let p = pair();
    for n in ["a.md", "b.md", "c.md"] {
        claude_writes(&p.a.dir, n, n);
    }
    p.start();
    // Wiped and made again between two rounds: another folder at the same path.
    fs::remove_dir_all(&p.b.dir).unwrap();
    fs::create_dir_all(&p.b.dir).unwrap();
    p.b.sync();
    p.a.sync();
    assert_eq!(p.a.names(), ["a.md", "b.md", "c.md"]);
    assert_eq!(p.b.names(), ["a.md", "b.md", "c.md"]);
}

#[test]
fn when_the_workspaces_memory_folder_moved_its_notes_wait_until_the_user_agrees() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    // B re-links the workspace to another checkout, whose memory has a note of its own.
    let other = checkout(&p.base.join("elsewhere").join("app"));
    let moved_dir = claude_made(&p.b.disk.profiles[0], &other);
    claude_writes(&moved_dir, "local.md", "Only here.");
    let linked = set_path_link(&p.b.d.config(), &ws_link_key("w1"), Some(&text(&other)));
    *p.b.d.cfg.lock().unwrap() = linked;
    p.b.sync();
    let moved = p.b.memory().moved;
    assert_eq!(moved.len(), 1);
    assert_eq!((moved[0].bucket.label.as_str(), moved[0].notes, moved[0].asked), ("App", 1, false));
    assert!(!moved_dir.join("a.md").exists(), "no notes of the two folders mix");
    assert_eq!(server_names(&p.s, PASS), ["a.md"]);
    // Asked once: not again for that folder.
    p.b.d.mgr.memory_asked(&[("ws:w1".into(), "default".into())]);
    p.b.sync();
    assert!(p.b.memory().moved[0].asked);
    // "Sync this folder": joined, nothing deleted.
    p.b.d.mgr.memory_sync_moved("ws:w1", "default");
    assert!(p.b.memory().moved.is_empty());
    assert!(moved_dir.join("a.md").exists() && moved_dir.join("local.md").exists());
    p.a.sync();
    assert_eq!(p.a.names(), ["a.md", "local.md"]);
}

#[test]
fn when_more_than_three_notes_are_deleted_at_once_the_deletes_wait_for_the_user() {
    let p = pair();
    for n in ["n1.md", "n2.md", "n3.md", "n4.md", "n5.md"] {
        claude_writes(&p.a.dir, n, n);
    }
    p.start();
    for n in ["n1.md", "n2.md", "n3.md", "n4.md"] {
        claude_deletes(&p.a.dir, n);
    }
    p.a.sync();
    let held = p.a.memory().held;
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].notes.len(), 4);
    assert_eq!(held[0].bucket.label, "App");
    assert_eq!(p.a.names(), ["n5.md"], "a held note is not written back");
    // The question stays until it is answered.
    p.a.sync();
    assert_eq!(p.a.memory().held, held);
    assert_eq!(p.a.names(), ["n5.md"]);
    p.b.sync();
    assert_eq!(p.b.names().len(), 5, "the deletes did not reach B");
    // Restore: the vault's notes come back.
    p.a.d.mgr.memory_settle_held("ws:w1", "default", &held[0].notes, false);
    assert_eq!(p.a.names().len(), 5);
    assert!(p.a.memory().held.is_empty());
    // Deleted again, and this time "Delete everywhere".
    for n in ["n1.md", "n2.md", "n3.md", "n4.md"] {
        claude_deletes(&p.a.dir, n);
    }
    p.a.sync();
    let held = p.a.memory().held;
    p.a.d.mgr.memory_settle_held("ws:w1", "default", &held[0].notes, true);
    p.b.sync();
    assert_eq!(p.b.names(), ["n5.md"]);
}

#[test]
fn when_the_user_deletes_in_the_memory_panel_the_deletes_reach_the_others_without_asking() {
    let p = pair();
    for n in ["n1.md", "n2.md", "n3.md", "n4.md", "n5.md"] {
        claude_writes(&p.a.dir, n, n);
    }
    p.start();
    // As the panel does it (#888): the note goes first, then the word that it was meant, by the
    // memory folder it was in.
    for n in ["n1.md", "n2.md", "n3.md", "n4.md"] {
        claude_deletes(&p.a.dir, n);
        p.a.d.mgr.memory_meant(&p.a.dir, n);
    }
    p.a.sync();
    assert!(p.a.memory().held.is_empty());
    p.b.sync();
    assert_eq!(p.b.names(), ["n5.md"]);
}

/// A delete in a memory folder this device does not sync, or of a note it never synced, says
/// nothing: no delete is waved through for a note of the same name elsewhere.
#[test]
fn a_panel_delete_outside_what_synced_marks_nothing() {
    let p = pair();
    for n in ["n1.md", "n2.md", "n3.md", "n4.md", "n5.md"] {
        claude_writes(&p.a.dir, n, n);
    }
    p.start();
    let before = p.a.d.vaults.memory.lock().unwrap().clone();
    for n in ["n1.md", "n2.md", "n3.md", "n4.md"] {
        p.a.d.mgr.memory_meant(&p.base.join("elsewhere"), n);
    }
    p.a.d.mgr.memory_meant(&p.a.dir, "never.md");
    assert!(*p.a.d.vaults.memory.lock().unwrap() == before, "the base is as it was");
    for n in ["n1.md", "n2.md", "n3.md", "n4.md"] {
        claude_deletes(&p.a.dir, n);
    }
    p.a.sync();
    assert_eq!(p.a.memory().held.len(), 1, "Claude Code's own deletes still ask");
}

#[test]
fn when_memory_sync_is_off_on_a_device_it_neither_sends_nor_takes_and_the_others_go_on() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    p.b.switch("ws:w1", false);
    claude_writes(&p.a.dir, "new.md", "New on A.");
    claude_writes(&p.b.dir, "mine.md", "Only on B.");
    p.a.sync();
    p.b.sync();
    assert!(p.b.note("new.md").is_none());
    assert_eq!(server_names(&p.s, PASS), ["a.md", "new.md"]);
    // A goes on syncing them.
    claude_writes(&p.a.dir, "more.md", "More.");
    p.a.sync();
    assert_eq!(server_names(&p.s, PASS), ["a.md", "more.md", "new.md"]);
}

#[test]
fn when_a_note_belongs_to_a_claude_account_not_on_the_other_device_it_is_not_written_there() {
    let p = pair();
    // A has a Claude account B has not.
    let work = profile(&p.base.join("A"), "acct-1");
    let work_dir = claude_made(&work, &p.app);
    claude_writes(&work_dir, "work.md", "Work account's.");
    let disk = Arc::new(Disk {
        profiles: vec![p.a.disk.profiles[0].clone(), work],
        after_read: Mutex::default(),
    });
    let mut deps = p.a.d.deps.clone();
    deps.memory = Some(disk.clone());
    let a = SyncManager::new(deps);
    a.set_account(Some(ACCOUNT));
    a.setup(PASS).unwrap();
    assert!(p.b.d.mgr.unlock(PASS, Secret::Passphrase));
    p.b.sync();
    a.sync_now();
    let notes = on_server(&p.s, PASS).notes("ws:w1", "acct-1");
    assert!(notes.contains_key("work.md"), "the vault keeps it");
    assert!(p.b.names().is_empty());
    let b_root = p.base.join("B").join("claude");
    assert!(!b_root.join("acct-1").exists(), "nothing is made for an account B has not");
}

#[test]
fn when_the_notes_are_too_large_for_the_server_the_settings_still_sync() {
    let p = pair();
    p.start();
    p.s.answer_memory_put(|| Err(SyncError::TooLarge));
    claude_writes(&p.a.dir, "big.md", "Large.");
    p.a.d.set_theme("forest");
    p.a.sync();
    assert_eq!(p.a.d.status(), Status::Synced);
    assert_eq!(p.s.payload(PASS)["settings"]["theme"], "forest");
    assert_eq!(p.a.problem(), Some(MemoryProblem::TooLarge));
    assert!(server_names(&p.s, PASS).is_empty(), "the notes did not go up");
}

/// Premium that ended is no sign-in that ended.
#[test]
fn notes_refused_without_premium_say_so() {
    let p = pair();
    p.start();
    p.s.answer_memory_put(|| Err(SyncError::PremiumRequired));
    claude_writes(&p.a.dir, "a.md", "A.");
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::PremiumRequired));
    assert_eq!(crate::report::memory_line(&p.a.memory()).summary, "Needs Premium");
}

#[test]
fn when_the_servers_copy_is_older_the_round_stops_and_this_devices_notes_can_go_on() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    let old = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "plan.md", "Version two.");
    claude_writes(&p.a.dir, "more.md", "More.");
    p.a.sync();
    let newest = p.s.memory.lock().unwrap().clone().unwrap();
    // The server serves the older copy again, under a revision it never had (a replay).
    *p.s.memory.lock().unwrap() = Some((old.0.clone(), old.1 + 10));
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    assert!(p.a.note("plan.md").unwrap().contains("Version two."), "nothing is written");
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts, "nothing is pushed");
    // An older revision too, of the newest notes or of older ones.
    for row in [(newest.0.clone(), newest.1 - 1), old.clone()] {
        *p.s.memory.lock().unwrap() = Some(row);
        p.a.sync();
        assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    }
    // "Use this device's notes": joined, nothing deleted, this device's versions keep the names.
    *p.s.memory.lock().unwrap() = Some((old.0, old.1 + 20));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), None);
    assert!(p.a.note("plan.md").unwrap().contains("Version two."));
    assert!(p.a.note("more.md").is_some());
    let on = on_server(&p.s, PASS).notes("ws:w1", "default");
    assert!(on["plan.md"]["text"].as_str().unwrap().contains("Version two."));
    assert!(on.contains_key("more.md"));
    // The answer holds at the next sync, also where nothing was left to send.
    p.a.sync();
    assert_eq!(p.a.problem(), None);
}

#[test]
fn when_the_server_holds_no_notes_for_a_vault_this_device_synced_the_round_stops_and_says_so() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    let rev = p.s.memory.lock().unwrap().as_ref().unwrap().1;
    for row in [None, Some((None, rev + 1))] {
        *p.s.memory.lock().unwrap() = row.clone();
        let puts = p.s.memory_puts.load(Ordering::SeqCst);
        p.a.sync();
        assert_eq!(p.a.problem(), Some(MemoryProblem::Gone), "{row:?}");
        assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts);
        assert_eq!(p.a.names(), ["a.md"]);
    }
}

#[test]
fn when_the_server_lost_both_the_first_device_back_asks_once_and_the_others_keep_their_notes() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    // Both rows at revisions far on, as everyday syncs leave them.
    p.s.blob.lock().unwrap().as_mut().unwrap().1 = 50;
    p.s.memory.lock().unwrap().as_mut().unwrap().1 = 50;
    p.a.sync();
    p.b.sync();
    // B edits; A is off and never sees it.
    claude_writes(&p.b.dir, "plan.md", "Version two, on B.");
    p.b.sync();
    // Premium lapsed and the vault was removed: both rows. A is back first.
    *p.s.blob.lock().unwrap() = None;
    *p.s.memory.lock().unwrap() = None;
    p.a.sync();
    assert_eq!((p.a.d.status(), p.a.problem()), (Status::Synced, Some(MemoryProblem::Gone)));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), None);
    assert_eq!(server_names(&p.s, PASS), ["plan.md"]);
    p.a.sync();
    assert_eq!(p.a.problem(), None, "the answer holds");
    // B joins the notes A made anew, without asking, and keeps its newer version beside them.
    p.b.sync();
    assert_eq!(p.b.problem(), None);
    assert!(all_texts(&p.b).contains("Version two, on B."), "{:?}", p.b.names());
    assert!(all_texts(&p.b).contains("Version one."));
    p.a.sync();
    assert_eq!(p.a.names(), p.b.names());
}

#[test]
fn when_the_servers_copy_belongs_to_another_vault_nothing_is_written_or_pushed() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    // Notes sealed under a vault this device does not have.
    let (other, vmk) = vault::create("another passphrase", "0123A-BCDEF-GHJKM-NPQRS", b"{}");
    let empty = r#"{"schema":1,"updatedAt":1,"buckets":{"ws:w1":{"default":{"x.md":{"text":"x","at":1}}}}}"#;
    let sealed = vault::seal_memory(&other, &vmk, empty.as_bytes()).unwrap();
    let rev = p.s.memory.lock().unwrap().as_ref().unwrap().1 + 1;
    *p.s.memory.lock().unwrap() = Some((Some(to_compact(&sealed)), rev));
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::OtherVault { replace: true }));
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts);
    assert_eq!(p.a.names(), ["a.md"]);
    // The settings vault moved between the settings round and the memory round (a reset
    // elsewhere): nothing goes over its notes.
    let (mine, rev) = p.s.peek().unwrap();
    let gets = Arc::new(AtomicUsize::new(0));
    let (n, theirs) = (gets.clone(), to_compact(&other));
    p.s.answer_get(move || match n.fetch_add(1, Ordering::SeqCst) {
        0 => SyncGet::Vault { envelope: mine.clone(), rev },
        _ => SyncGet::Vault { envelope: theirs.clone(), rev: rev + 1 },
    });
    p.a.d.mgr.memory_replace();
    assert_eq!(p.a.problem(), Some(MemoryProblem::OtherVault { replace: false }));
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts);
    *p.s.get_override.lock().unwrap() = None;
    // Still this device's vault: "Replace with this device's notes".
    p.a.d.mgr.memory_replace();
    assert_eq!(p.a.problem(), None);
    assert_eq!(server_names(&p.s, PASS), ["a.md"]);
}

#[test]
fn when_the_vault_is_reset_the_servers_notes_are_emptied_and_every_device_keeps_its_own() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    claude_writes(&p.b.dir, "b.md", "B, before the reset.");
    p.b.sync();
    p.a.sync();
    p.a.d.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    let new = "brand-new-passphrase";
    assert!(server_names(&p.s, new).is_empty(), "the server's notes are emptied");
    assert_eq!(p.a.names(), ["a.md", "b.md"], "A keeps its own");
    // B catches up with the new vault: its notes join, none deleted anywhere.
    claude_writes(&p.b.dir, "c.md", "B, after.");
    p.b.sync();
    assert_eq!(p.b.d.status(), Status::Locked);
    assert!(p.b.d.mgr.unlock(new, Secret::Passphrase));
    p.b.sync();
    p.a.sync();
    p.b.sync();
    assert_eq!(p.a.names(), ["a.md", "b.md", "c.md"]);
    assert_eq!(p.b.names(), ["a.md", "b.md", "c.md"]);
    assert!(p.a.memory().copies.is_empty() && p.b.memory().copies.is_empty());
}

/// A base that is there but does not load is not taken for none: the round stops, writes no
/// base over it and brings back no note deleted here.
#[test]
fn an_unreadable_base_stops_the_round_and_is_not_written_over() {
    let p = pair();
    claude_writes(&p.a.dir, "old.md", "Old idea.");
    claude_writes(&p.a.dir, "keep.md", "Kept.");
    p.start();
    claude_deletes(&p.b.dir, "old.md");
    let before = p.b.d.vaults.memory.lock().unwrap().clone();
    p.b.d.vaults.memory_unreadable.store(true, Ordering::SeqCst);
    p.b.sync();
    assert_eq!(p.b.problem(), Some(MemoryProblem::Internal));
    assert_eq!(p.b.names(), ["keep.md"]);
    assert!(*p.b.d.vaults.memory.lock().unwrap() == before);
    // Once it loads again, the delete goes out as before.
    p.b.d.vaults.memory_unreadable.store(false, Ordering::SeqCst);
    p.b.sync();
    p.a.sync();
    assert_eq!(
        (p.a.names(), p.b.names()),
        (vec!["keep.md".to_owned()], vec!["keep.md".to_owned()])
    );
}

/// A round with nothing new leaves the sealed base as it is; one with a change saves it.
#[test]
fn an_idle_round_does_not_rewrite_the_base() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    p.a.sync();
    let saves = || p.a.d.vaults.memory_saves.load(Ordering::SeqCst);
    let before = saves();
    p.a.sync();
    assert_eq!(saves(), before);
    claude_writes(&p.a.dir, "b.md", "B.");
    p.a.sync();
    assert_eq!(saves(), before + 1);
}

#[test]
fn when_the_device_has_no_keystore_no_memory_round_runs_and_nothing_is_stored() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.a.d.secrets.available.store(false, Ordering::SeqCst);
    setup(&p.a.d, PASS);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::NoKeystore));
    assert_eq!(p.s.memory_gets.load(Ordering::SeqCst), 0);
    assert!(p.s.memory.lock().unwrap().is_none());
    assert!(p.a.d.vaults.memory.lock().unwrap().is_empty());
}

#[test]
fn when_several_workspaces_share_one_memory_it_syncs_once_under_the_same_one() {
    let p = pair();
    // A worktree of the app, saved as a workspace of its own on both devices.
    let git_dir = p.app.join(".git").join("worktrees").join("app-fix");
    let fix = p.base.join("code").join("app-fix");
    fs::create_dir_all(&git_dir).unwrap();
    fs::create_dir_all(&fix).unwrap();
    fs::write(fix.join(".git"), format!("gitdir: {}\n", text(&git_dir))).unwrap();
    fs::write(git_dir.join("commondir"), "../..\n").unwrap();
    fs::write(git_dir.join("gitdir"), format!("{}\n", text(&fix.join(".git")))).unwrap();
    for m in [&p.a, &p.b] {
        m.d.edit(|c| {
            c["workspaces"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "id": "w0", "name": "Fix", "rootCwd": text(&fix) }));
        });
    }
    // Switched on in the worktree's workspace only, on both: still the checkout's syncs it.
    p.a.switch("ws:w1", false);
    p.b.switch("ws:w1", false);
    p.a.switch("ws:w0", true);
    p.b.switch("ws:w0", true);
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    let on = on_server(&p.s, PASS);
    assert_eq!(on.buckets.keys().collect::<Vec<_>>(), ["ws:w1"]);
    assert_eq!(p.b.names(), ["a.md"]);
    let through = p.a.memory().through;
    assert_eq!(through.len(), 1);
    assert_eq!((through[0].label.as_str(), through[0].owner.as_str()), ("Fix", "App"));
    // #888: the switch is the folder's. It shows on in both workspaces' menus, and off in either
    // stops the folder's sync (one key left on would sync it on).
    let (config, state) = (p.a.d.config(), p.a.memory());
    assert!(memory_switched(&config, ACCOUNT, Some(&state), "ws:w0"));
    assert!(memory_switched(&config, ACCOUNT, Some(&state), "ws:w1"));
    assert!(!memory_switched(&config, ACCOUNT, Some(&state), "ws:other"));
    let off = switch_memory_sync(&config, ACCOUNT, Some(&state), "ws:w1", false);
    assert!(memory_keys(&off, ACCOUNT).is_empty());
    assert!(!memory_switched(&off, ACCOUNT, Some(&state), "ws:w0"));
    let on = switch_memory_sync(&off, ACCOUNT, Some(&state), "ws:w1", true);
    assert_eq!(memory_keys(&on, ACCOUNT), ["ws:w1"]);
}

/// The notes of `w1` the server holds: none while it has no row for them.
fn sent(s: &Server) -> Vec<String> {
    if s.memory.lock().unwrap().is_none() {
        return Vec::new();
    }
    server_names(s, PASS)
}

/// #888: a workspace another account's sync brought in (#285) is held back from Settings Sync
/// until the user keeps it, and so are its notes.
#[test]
fn when_a_workspace_is_another_accounts_it_sends_no_notes() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.a.d.deps.origins.record(&Config::new(), &p.a.d.config(), "other@x.de");
    setup(&p.a.d, PASS);
    p.a.sync();
    let shown = p.a.d.mgr.state().foreign;
    assert!(shown.contains(&("workspaces", "w1".to_string())), "{shown:?}");
    assert!(sent(&p.s).is_empty(), "held back with its workspace");
    assert_eq!(p.a.memory().workspaces, 0);
    // Kept: this account's from now on, and its notes sync.
    p.a.d.mgr.settle_foreign(ACCOUNT, &shown, true);
    p.a.sync();
    assert_eq!(sent(&p.s), ["a.md"]);
}

/// #888, #858: while the marks cannot be read, a workspace that no sync marked as this account's
/// and that the vault lacks is held back from Settings Sync, and so are its notes.
#[test]
fn when_a_workspace_is_unmarked_while_the_origins_cannot_be_read_it_sends_no_notes() {
    let mut p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    let unknown = crate::origin::Origins::load(None, Err(io::Error::other("locked")), false);
    p.a.d.deps.origins = Arc::new(unknown);
    p.a.d.mgr = p.a.d.reboot(ACCOUNT);
    setup(&p.a.d, PASS);
    p.a.sync();
    assert_eq!(p.a.d.mgr.state().held_back, 1, "the workspace is held back");
    assert!(sent(&p.s).is_empty(), "and its notes with it");
    assert_eq!(p.a.memory().workspaces, 0);
}

/// #888: a base that was read and no longer opens (a keyring reset, a data folder copied from
/// another machine) will not open later either. It is dropped and the round joins: every note of
/// the vault and of this device is kept, one deleted here meanwhile comes back, and the state
/// says so.
#[test]
fn when_the_memory_base_no_longer_opens_the_next_round_joins_and_deletes_nothing() {
    let p = pair();
    claude_writes(&p.a.dir, "old.md", "Old idea.");
    claude_writes(&p.a.dir, "keep.md", "Kept.");
    p.start();
    // Since B's last round: a note deleted and one written on B, one written on A.
    claude_deletes(&p.b.dir, "old.md");
    claude_writes(&p.b.dir, "mine.md", "Only on B.");
    claude_writes(&p.a.dir, "theirs.md", "New on A.");
    p.a.sync();
    p.b.d.vaults.memory_shut.store(true, Ordering::SeqCst);
    p.b.sync();
    assert_eq!(p.b.problem(), None);
    assert!(p.b.memory().rejoined);
    let all = ["keep.md", "mine.md", "old.md", "theirs.md"];
    assert_eq!(p.b.names(), all, "joined: none deleted");
    assert_eq!(server_names(&p.s, PASS), all);
    // The base it saved opens again: the next rounds merge as before, and a delete goes out.
    claude_deletes(&p.b.dir, "old.md");
    p.b.sync();
    p.a.sync();
    assert_eq!(p.a.names(), ["keep.md", "mine.md", "theirs.md"]);
}

/// #888: a server without the memory route did not sync the notes. That is not "no notes
/// stored": a device that synced notes before is not offered to go on from its own.
#[test]
fn when_the_server_has_no_memory_route_the_notes_did_not_sync_and_nothing_is_offered() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.s.answer_memory_get(|| Err(SyncError::NoRoute));
    claude_writes(&p.a.dir, "b.md", "B.");
    p.a.sync();
    assert_eq!(p.a.d.status(), Status::Synced, "the settings synced");
    assert_eq!(p.a.problem(), Some(MemoryProblem::NoRoute));
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts, "nothing was sent");
    let state = p.a.memory();
    assert_eq!(crate::report::memory_line(&state).summary, "Notes did not sync");
    assert!(crate::copy::memory_asks(&state).is_empty(), "no \"Use this device's notes\"");
}

/// #888: the memory panel's switch stands for a picked folder where no workspace has that memory
/// and its path is known and leads back to it. Switched on, its notes sync; the other device is
/// offered "Sync here", takes nothing before that click, and then syncs it under the vault's key.
#[test]
fn when_the_user_picks_a_memory_folder_no_workspace_has_its_notes_sync_and_are_offered_elsewhere() {
    let p = pair();
    p.start();
    let notes = checkout(&p.base.join("notes"));
    let dir_a = claude_made(&p.a.disk.profiles[0], &notes);
    let dir_b = claude_made(&p.b.disk.profiles[0], &notes);
    claude_writes(&dir_a, "idea.md", "An idea.");
    let panel = |m: &Mem, dir: &Path, cwd: Option<&Path>| {
        let cwd = cwd.map(text);
        m.d.mgr.memory_panel_key("default", dir, cwd.as_deref())
    };
    let key = panel(&p.a, &dir_a, Some(&notes)).expect("a folder that can be picked");
    assert!(key.starts_with("folder:") && key.ends_with("/notes"), "{key}");
    // Not where its path is not known, or leads to another memory folder.
    assert_eq!(panel(&p.a, &dir_a, None), None);
    assert_eq!(panel(&p.a, &dir_a, Some(&p.app)), None);
    // A memory folder a workspace has is that workspace's.
    assert_eq!(panel(&p.a, &p.a.dir, None).as_deref(), Some("ws:w1"));

    p.a.switch(&key, true);
    p.a.sync();
    assert_eq!(p.a.memory().folders, 1);
    let folder = on_server(&p.s, PASS).notes(&key, "default");
    assert_eq!(folder.keys().collect::<Vec<_>>(), ["idea.md"]);

    // B has not picked it: offered on its Sync page, and nothing is written before the click.
    p.b.sync();
    assert_eq!(p.b.memory().offered, std::slice::from_ref(&key));
    let asks = crate::copy::memory_asks(&p.b.memory());
    let here = (crate::copy::SYNC_HERE, crate::copy::MemoryAction::SyncHere(key.clone()));
    assert!(asks.iter().any(|a| a.actions == [here.clone()]), "{asks:?}");
    assert!(!dir_b.join("idea.md").exists());
    // B's own panel takes the vault's key for that folder, path known or not.
    assert_eq!(panel(&p.b, &dir_b, None), Some(key.clone()));
    p.b.switch(&key, true);
    p.b.sync();
    assert!(dir_b.join("idea.md").exists());
    assert!(p.b.memory().offered.is_empty());
}

/// #888: a folder picked in the panel, and a workspace saved there later that nobody switched
/// on: the folder still syncs, so the workspace's switch shows on, and off stops the folder too.
#[test]
fn a_workspace_saved_in_a_picked_folder_shows_its_sync_on_and_off_stops_it() {
    let p = pair();
    p.start();
    let notes = checkout(&p.base.join("notes"));
    let dir_a = claude_made(&p.a.disk.profiles[0], &notes);
    claude_writes(&dir_a, "idea.md", "An idea.");
    let key = p.a.d.mgr.memory_panel_key("default", &dir_a, Some(text(&notes).as_str())).unwrap();
    p.a.switch(&key, true);
    p.a.sync();
    p.a.d.edit(|c| {
        let w2 = json!({ "id": "w2", "name": "Notes", "rootCwd": text(&notes) });
        c["workspaces"].as_array_mut().unwrap().push(w2);
    });
    p.a.sync();
    let (config, state) = (p.a.d.config(), p.a.memory());
    assert_eq!(on_server(&p.s, PASS).notes(&key, "default").len(), 1, "still the folder's");
    assert!(memory_switched(&config, ACCOUNT, Some(&state), "ws:w2"), "{:?}", state.through);
    let off = switch_memory_sync(&config, ACCOUNT, Some(&state), "ws:w2", false);
    assert_eq!(memory_keys(&off, ACCOUNT), ["ws:w1"], "off takes the picked folder out");
}

/// #280's pace: the app's timer starts a round only where a note changed in a synced memory
/// folder since the last memory round read it.
#[test]
fn the_tick_starts_a_round_only_after_a_note_changed() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    // Twice: the round after one that wrote into the folder sees it as it stays.
    p.a.sync();
    p.a.sync();
    let rounds = || p.s.memory_gets.load(Ordering::SeqCst);
    let before = rounds();
    p.a.d.mgr.memory_tick();
    assert_eq!(rounds(), before, "nothing changed: no round");
    claude_writes(&p.a.dir, "b.md", "B.");
    p.a.d.mgr.memory_tick();
    assert_eq!(rounds(), before + 1);
    assert_eq!(server_names(&p.s, PASS), ["a.md", "b.md"]);
    // At most one idle round more, where the round itself wrote into the folder.
    p.a.d.mgr.memory_tick();
    let settled = rounds();
    p.a.d.mgr.memory_tick();
    assert_eq!(rounds(), settled, "and none once the folder rests");
    // Switched off, nothing is watched.
    p.a.switch("ws:w1", false);
    p.a.sync();
    claude_writes(&p.a.dir, "c.md", "C.");
    let off = rounds();
    p.a.d.mgr.memory_tick();
    assert_eq!(rounds(), off);
}

#[test]
fn the_keys_a_device_syncs_are_its_own_per_account() {
    let config = base_config("ocean");
    let config = config.as_object().unwrap();
    let on = set_memory_sync(config, ACCOUNT, "ws:b", true);
    let on = set_memory_sync(&on, ACCOUNT, "ws:a", true);
    let on = set_memory_sync(&on, ACCOUNT, "not a key", true);
    assert_eq!(memory_keys(&on, ACCOUNT), ["ws:a", "ws:b"]);
    assert!(memory_keys(&on, "other@test").is_empty());
    assert!(!to_compact(&Value::Object(on.clone())).contains(ACCOUNT), "never the email");
    let off = set_memory_sync(&on, ACCOUNT, "ws:a", false);
    assert_eq!(memory_keys(&off, ACCOUNT), ["ws:b"]);
    // Not synced: `ui` never is.
    assert!(payload::pick(&on, 1, |_| None, |_| None).get("ui").is_none());
}

#[test]
fn when_the_server_cannot_be_reached_for_the_notes_the_settings_stay_synced() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    p.s.answer_memory_get(|| Err(SyncError::Network));
    p.a.sync();
    assert_eq!(p.a.d.status(), Status::Synced);
    assert_eq!(p.a.problem(), Some(MemoryProblem::Offline));
    // The last round's facts stand beside why this one stopped.
    assert_eq!(p.a.memory().notes, 1);
}

#[test]
fn when_two_devices_push_at_once_the_one_that_lost_merges_the_others_notes_and_both_land() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    claude_writes(&p.a.dir, "from_a.md", "Written on A.");
    claude_writes(&p.b.dir, "from_b.md", "Written on B.");
    // B pushes between A's pull and A's push.
    let b = p.b.d.mgr.clone();
    p.s.on_memory_put(move || b.sync_now());
    p.a.sync();
    assert_eq!(p.a.problem(), None);
    assert_eq!(server_names(&p.s, PASS), ["a.md", "from_a.md", "from_b.md"]);
    assert_eq!(p.a.names(), ["a.md", "from_a.md", "from_b.md"]);
    p.b.sync();
    assert_eq!(p.b.names(), ["a.md", "from_a.md", "from_b.md"]);
}

#[test]
fn before_pushing_onto_a_row_that_names_no_vault_the_settings_vault_is_asked_again() {
    let p = pair();
    // Memory sync switched on only after the setup, so no notes went up yet.
    p.a.switch("ws:w1", false);
    setup(&p.a.d, PASS);
    p.a.switch("ws:w1", true);
    // A reset elsewhere left the empty row, and moves the settings vault after this device's
    // settings round.
    *p.s.memory.lock().unwrap() = Some((None, 3));
    let (mine, rev) = p.s.peek().unwrap();
    let (other, _) = vault::create("another passphrase", "0123A-BCDEF-GHJKM-NPQRS", b"{}");
    let gets = Arc::new(AtomicUsize::new(0));
    let (n, theirs) = (gets.clone(), to_compact(&other));
    p.s.answer_get(move || match n.fetch_add(1, Ordering::SeqCst) {
        0 => SyncGet::Vault { envelope: mine.clone(), rev },
        _ => SyncGet::Vault { envelope: theirs.clone(), rev: rev + 1 },
    });
    claude_writes(&p.a.dir, "a.md", "A.");
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::OtherVault { replace: false }));
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts);
    assert_eq!(*p.s.memory.lock().unwrap(), Some((None, 3)));
    // With the vault still this device's, the notes go up onto it.
    *p.s.get_override.lock().unwrap() = None;
    p.a.sync();
    assert_eq!(p.a.problem(), None);
    assert_eq!(server_names(&p.s, PASS), ["a.md"]);
}

#[test]
fn a_note_spelt_in_another_case_on_the_other_device_is_one_note_written_as_each_spells_it() {
    let p = pair();
    let note = "---\nname: Role\ndescription: the role\n---\nA data engineer.\n";
    fs::write(p.a.dir.join("Role.md"), note).unwrap();
    fs::write(p.a.dir.join("MEMORY.md"), "- [Role](Role.md) — the role\n").unwrap();
    p.b.switch("ws:w1", false);
    fs::write(p.b.dir.join("role.md"), note).unwrap();
    fs::write(p.b.dir.join("MEMORY.md"), "- [Role](role.md) — the role\n").unwrap();
    p.start();
    p.b.switch("ws:w1", true);
    p.b.sync();
    assert_eq!(p.b.names(), ["role.md"]);
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    for _ in 0..2 {
        p.a.sync();
        p.b.sync();
    }
    assert_eq!(
        p.s.memory_puts.load(Ordering::SeqCst),
        puts,
        "idle: no spelling goes back and forth"
    );
    // A change on A lands in B's own spelling, its row too.
    let changed = note.replace("A data engineer.", "A data engineer, now lead.");
    fs::write(p.a.dir.join("Role.md"), &changed).unwrap();
    p.a.sync();
    p.b.sync();
    assert_eq!(p.b.names(), ["role.md"]);
    assert_eq!(p.b.note("role.md").unwrap(), changed);
    assert_eq!(p.b.index(), "- [Role](role.md) — the role\n");
}

#[test]
fn disabling_sync_drops_the_memory_base_with_the_vault() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    assert!(p.a.d.vaults.memory.lock().unwrap().contains_key(ACCOUNT));
    p.a.d.mgr.disable();
    assert!(p.a.d.vaults.memory.lock().unwrap().is_empty());
    assert_eq!(p.a.d.mgr.state().memory, None);
    assert_eq!(p.a.names(), ["a.md"], "the notes stay on disk");
}

#[test]
fn a_memory_folder_that_cannot_be_read_says_so_and_changes_nothing() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    claude_writes(&p.a.dir, "b.md", "B.");
    p.start();
    // An index that is not text: its rows cannot be read, and a note missed would be a delete.
    fs::write(p.b.dir.join("MEMORY.md"), [0xff, 0xfe]).unwrap();
    p.b.sync();
    let waits = p.b.memory().waits;
    let waiting = Waiting { key: "ws:w1".into(), label: "App".into(), wait: Wait::Folder };
    assert_eq!(waits, [waiting]);
    assert_eq!(server_names(&p.s, PASS), ["a.md", "b.md"]);
}

#[test]
fn going_on_from_this_devices_notes_holds_also_where_it_has_none_to_send() {
    let p = pair();
    claude_writes(&p.a.dir, "a.md", "A.");
    p.start();
    // B's memory folder waits, and the server lost the notes.
    fs::remove_dir_all(&p.b.dir).unwrap();
    *p.s.memory.lock().unwrap() = None;
    p.b.sync();
    assert_eq!(p.b.problem(), Some(MemoryProblem::Gone));
    p.b.d.mgr.memory_use_mine();
    assert_eq!(p.b.problem(), None);
    p.b.sync();
    assert_eq!(p.b.problem(), None, "the answer holds");
    // A joins the notes B made anew: its own go up again, none lost.
    p.a.sync();
    assert_eq!(p.a.problem(), None);
    assert_eq!(server_names(&p.s, PASS), ["a.md"]);
}

/// #849: one device's answer must not take the others' newer notes.
#[test]
fn when_one_device_goes_on_from_its_own_notes_the_others_keep_their_newer_ones() {
    // "Replace with this device's notes", the server's notes damaged.
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    claude_writes(&p.b.dir, "plan.md", "Version two, on B.");
    p.b.sync();
    let (env, rev) = p.s.memory.lock().unwrap().clone().unwrap();
    let mut v: Value = serde_json::from_str(&env.unwrap()).unwrap();
    v["payload"]["tag"] = json!("AAAAAAAAAAAAAAAAAAAAAA==");
    *p.s.memory.lock().unwrap() = Some((Some(to_compact(&v)), rev));
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Unreadable));
    p.a.d.mgr.memory_replace();
    assert_eq!(p.a.problem(), None);
    p.b.sync();
    assert_eq!(p.b.problem(), None);
    assert!(all_texts(&p.b).contains("Version two, on B."), "{:?}", p.b.names());
    // "Use this device's notes" on a device behind, the server back at an older copy.
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    let old = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "other.md", "Other.");
    p.a.sync();
    p.b.sync();
    claude_writes(&p.b.dir, "plan.md", "Version two, on B.");
    p.b.sync();
    *p.s.memory.lock().unwrap() = Some(old);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), None);
    // Whatever revision the server claims after.
    p.s.memory.lock().unwrap().as_mut().unwrap().1 = 100;
    p.b.sync();
    assert!(all_texts(&p.b).contains("Version two, on B."), "{:?}", p.b.names());
}

/// #849: a note that came without a row (or with one this device does not
/// take, or under another spelling) is deleted for good on the device it came to.
#[test]
fn a_delete_on_the_receiving_device_sticks_for_a_note_without_a_row_at_its_origin() {
    for long_row in [false, true] {
        let p = pair();
        fs::write(p.a.dir.join("x.md"), "---\nname: x\ndescription: about x\n---\nbody\n").unwrap();
        claude_writes(&p.a.dir, "keep.md", "Kept.");
        if long_row {
            let index = fs::read_to_string(p.a.dir.join("MEMORY.md")).unwrap();
            let long = format!("- [x](x.md) - {}\n", "y".repeat(400));
            fs::write(p.a.dir.join("MEMORY.md"), format!("{index}{long}")).unwrap();
        }
        p.start();
        assert_eq!(p.b.names(), ["keep.md", "x.md"]);
        claude_deletes(&p.b.dir, "x.md");
        for _ in 0..3 {
            p.b.sync();
            p.a.sync();
        }
        assert_eq!(p.b.names(), ["keep.md"], "long row: {long_row}");
        assert_eq!(p.a.names(), ["keep.md"], "long row: {long_row}");
    }
    let p = pair();
    let note = "---\nname: Role\ndescription: the role\n---\nA data engineer.\n";
    fs::write(p.a.dir.join("Role.md"), note).unwrap();
    fs::write(p.a.dir.join("MEMORY.md"), "- [Role](Role.md) - the role\n").unwrap();
    p.b.switch("ws:w1", false);
    fs::write(p.b.dir.join("role.md"), note).unwrap();
    fs::write(p.b.dir.join("MEMORY.md"), "- [Role](role.md) - the role\n").unwrap();
    p.start();
    p.b.switch("ws:w1", true);
    p.b.sync();
    claude_deletes(&p.b.dir, "role.md");
    p.b.sync();
    p.a.sync();
    assert!(p.b.names().is_empty(), "{:?}", p.b.names());
    assert!(p.a.names().is_empty(), "{:?}", p.a.names());
}

/// WHEN the app gave a project's folder another name and its memory folder went along THEN nobody is
/// asked, and what is deleted or written there from then on goes to the other devices. One that a note did
/// not reach joins the vault's: nothing is deleted anywhere.
#[test]
fn a_memory_folder_the_app_moved_syncs_on() {
    for all in [true, false] {
        let mut p = pair();
        claude_writes(&p.a.dir, "a.md", "A.");
        claude_writes(&p.a.dir, "b.md", "B.");
        p.start();
        assert_eq!(p.b.names(), ["a.md", "b.md"]);
        let other = checkout(&p.base.join("code").join("shop"));
        let was = p.b.dir.clone();
        let dir =
            p.b.disk.profiles[0].root.join("projects").join(mangle_project_dir(&text(&other)));
        p.b.dir = dir.join("memory");
        if all {
            fs::rename(was.parent().unwrap(), &dir).unwrap();
        } else {
            // One was there already: they went one by one.
            fs::create_dir_all(&p.b.dir).unwrap();
            for file in ["a.md", "MEMORY.md"] {
                fs::rename(was.join(file), p.b.dir.join(file)).unwrap();
            }
        }
        let linked = set_path_link(&p.b.d.config(), &ws_link_key("w1"), Some(&text(&other)));
        *p.b.d.cfg.lock().unwrap() = linked;
        let (was, now) = (text(&was), text(&p.b.dir));
        let went = p.b.d.mgr.between_rounds(Duration::from_secs(5), || was.clone());
        p.b.d.mgr.memory_went(&|path| (path == went).then(|| now.clone()));
        p.b.sync();
        assert!(p.b.memory().moved.is_empty(), "nobody is asked");
        assert_eq!(p.b.names(), ["a.md", "b.md"], "whole: {all}");
        claude_writes(&p.b.dir, "new.md", "New.");
        claude_deletes(&p.b.dir, "a.md");
        p.b.sync();
        p.a.sync();
        assert_eq!(p.a.names(), ["b.md", "new.md"], "whole: {all}");
    }
}

/// WHEN a folder that was picked for the memory sync gets another name THEN its key stays, which the other
/// devices know it by, and leads to the folder as it is called now.
#[test]
fn a_picked_folder_is_found_under_its_new_name() {
    let config = |links: Value| {
        let ui = json!({"memorySync": {"x": ["folder:~/code/app", "folder:/srv/old", "ws:w1"]}});
        json!({"ui": ui, "pathLinks": {"links": links}}).as_object().unwrap().clone()
    };
    let now = |path: &str| {
        let path = path.replace('\\', "/");
        path.strip_suffix("/code/app").map(|before| format!("{before}/code/shop"))
    };
    let went = follow_picked_folders(&config(json!({})), "/home/me", &now);
    assert_eq!(went["pathLinks"]["links"], json!({"memory:~/code/app": "/home/me/code/shop"}));
    let linked = config(json!({"memory:/srv/old": "/data/code/app"}));
    let went = follow_picked_folders(&linked, "", &now);
    assert_eq!(went["pathLinks"]["links"], json!({"memory:/srv/old": "/data/code/shop"}));
    assert_eq!(went["ui"], linked["ui"]);
}

/// #849: a moved folder waits for the user also after the base was dropped
/// for another reason.
#[test]
fn a_moved_folder_still_waits_after_the_base_is_dropped() {
    for reset in [false, true] {
        let p = pair();
        claude_writes(&p.a.dir, "a.md", "A.");
        p.start();
        let other = checkout(&p.base.join("elsewhere").join("app"));
        let moved_dir = claude_made(&p.b.disk.profiles[0], &other);
        claude_writes(&moved_dir, "local.md", "Only here.");
        let linked = set_path_link(&p.b.d.config(), &ws_link_key("w1"), Some(&text(&other)));
        *p.b.d.cfg.lock().unwrap() = linked;
        p.b.sync();
        assert_eq!(p.b.memory().moved.len(), 1);
        if reset {
            p.a.d.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
            p.a.sync();
            p.b.sync();
            assert!(p.b.d.mgr.unlock("brand-new-passphrase", Secret::Passphrase));
            p.b.sync();
        } else {
            p.b.d.mgr.memory_use_mine();
        }
        p.a.sync();
        assert_eq!(p.b.memory().moved.len(), 1, "reset: {reset}");
        assert!(!moved_dir.join("a.md").exists(), "reset: {reset}: no notes of two folders mix");
        assert_eq!(p.a.names(), ["a.md"], "reset: {reset}");
    }
}

/// #849: a device whose clock runs behind the notes' stamp never stamps two
/// pushes alike, so the copy before the last is still older.
#[test]
fn an_older_copy_with_a_stamp_from_a_clock_ahead_is_still_stopped() {
    let (p, c) = pair_clock();
    claude_writes(&p.a.dir, "a.md", "one");
    p.start();
    c.store(10_000_000, Ordering::SeqCst);
    claude_writes(&p.b.dir, "b.md", "B");
    p.b.sync();
    c.store(2_000, Ordering::SeqCst);
    p.a.sync();
    claude_writes(&p.a.dir, "a.md", "two");
    p.a.sync();
    let older = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "a.md", "three");
    p.a.sync();
    let newest = p.s.memory.lock().unwrap().clone().unwrap();
    *p.s.memory.lock().unwrap() = Some((older.0, newest.1));
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    assert!(p.a.note("a.md").unwrap().contains("three"));
}

/// #849: the highest stamp seen outlives a base made anew, so an old copy of the notes
/// made before is still stopped.
#[test]
fn an_older_copy_of_notes_made_before_is_still_stopped() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    let old = p.s.memory.lock().unwrap().clone().unwrap();
    *p.s.memory.lock().unwrap() = None;
    p.a.sync();
    p.a.d.mgr.memory_use_mine();
    claude_writes(&p.a.dir, "plan.md", "Version two.");
    p.a.sync();
    *p.s.memory.lock().unwrap() = Some((old.0, 100));
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    assert!(p.a.note("plan.md").unwrap().contains("Version two."));
}

/// #849: Windows opens both spellings of a folder as one. So does macOS's
/// default file system.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn one_folder_under_two_spellings_syncs_once() {
    let p = pair();
    let lower = text(&p.app).to_lowercase();
    // A Mac's file system can tell case apart: two folders there, and nothing to check.
    if !Path::new(&lower).exists() {
        return;
    }
    p.a.d.edit(|c| {
        c["workspaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "w0", "name": "Lower", "rootCwd": lower }));
    });
    p.a.switch("ws:w0", true);
    claude_writes(&p.a.dir, "a.md", "A.");
    setup(&p.a.d, PASS);
    p.a.sync();
    assert_eq!(on_server(&p.s, PASS).buckets.len(), 1);
    assert_eq!(p.a.memory().through.len(), 1);
}

/// One memory folder that a second workspace (`w2`) reaches by another path, as a file system
/// that opens two spellings of a path as one folder answers: the same identity under both.
#[cfg(unix)]
struct Alias {
    profiles: Vec<Profile>,
    dir: PathBuf,
}

#[cfg(unix)]
impl MemoryDisk for Alias {
    fn profiles(&self, _: &Config) -> Vec<Profile> {
        self.profiles.clone()
    }
    fn home(&self) -> String {
        String::new()
    }
    fn find(&self, key: &str, profile: &str, config: &Config, profiles: &[Profile]) -> Found {
        if key != "ws:w2" {
            return folders::find(key, profile, config, profiles, "");
        }
        match folders::find("ws:w1", profile, config, profiles, "") {
            Found::Here(f) => Found::Here(MemoryFolder { dir: self.dir.clone(), ..f }),
            found => found,
        }
    }
}

/// #849: outside Windows a memory folder is one by its identity,
/// whatever its path is spelt like (macOS's default file system opens `/a/Repo` and `/a/repo` as
/// one folder), so it syncs once there too.
#[cfg(unix)]
#[test]
fn one_memory_folder_reached_by_two_paths_syncs_once() {
    let p = pair();
    let alias = p.base.join("alias");
    std::os::unix::fs::symlink(p.a.dir.parent().unwrap(), &alias).unwrap();
    p.a.d.edit(|c| {
        c["workspaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "w2", "name": "Again", "rootCwd": text(&p.app) }));
    });
    p.a.switch("ws:w2", true);
    let profiles = p.a.disk.profiles.clone();
    let mut deps = p.a.d.deps.clone();
    deps.memory = Some(Arc::new(Alias { profiles, dir: alias.join("memory") }));
    let a = SyncManager::new(deps);
    a.set_account(Some(ACCOUNT));
    claude_writes(&p.a.dir, "a.md", "A.");
    a.setup(PASS).unwrap();
    a.sync_now();
    let on = on_server(&p.s, PASS);
    assert_eq!(on.buckets.keys().collect::<Vec<_>>(), ["ws:w1"]);
    let through = a.state().memory.expect("a memory round ran").through;
    assert_eq!(through.len(), 1);
    assert_eq!((through[0].label.as_str(), through[0].owner.as_str()), ("Again", "App"));
}

/// #849: a row the user removed is not put back by a change of the text.
#[test]
fn a_row_the_user_removed_is_not_put_back_by_a_change_from_elsewhere() {
    let p = pair();
    claude_writes(&p.a.dir, "x.md", "one\ntwo\nthree");
    p.start();
    fs::write(p.b.dir.join("MEMORY.md"), "").unwrap();
    p.b.sync();
    p.a.sync();
    claude_writes(&p.a.dir, "x.md", "one\ntwo\nthree, changed on A");
    p.a.sync();
    p.b.sync();
    assert!(p.b.note("x.md").unwrap().contains("changed on A"));
    assert_eq!(p.b.index(), "");
}

/// #849: no answer at the settings check is offline, not another vault.
#[test]
fn no_answer_at_the_settings_check_says_offline() {
    let p = pair();
    p.a.switch("ws:w1", false);
    setup(&p.a.d, PASS);
    p.a.switch("ws:w1", true);
    *p.s.memory.lock().unwrap() = Some((None, 3));
    let (mine, rev) = p.s.peek().unwrap();
    let gets = Arc::new(AtomicUsize::new(0));
    let n = gets.clone();
    p.s.answer_get(move || match n.fetch_add(1, Ordering::SeqCst) {
        0 => SyncGet::Vault { envelope: mine.clone(), rev },
        _ => SyncGet::Network,
    });
    claude_writes(&p.a.dir, "a.md", "A.");
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Offline));
}

/// #849: a copy without this device's last push is no descendant of its
/// base, also once a device behind pushed onto it.
#[test]
fn after_a_restore_from_a_backup_a_device_keeps_the_edits_it_had_synced() {
    // An honest restore: the night's backup, then the other device works on.
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    claude_writes(&p.a.dir, "other.md", "Other.");
    p.start();
    let backup = p.s.memory.lock().unwrap().clone().unwrap();
    for i in 1..=3 {
        claude_writes(&p.a.dir, "plan.md", &format!("Morning edit {i}, on A."));
        p.a.sync();
    }
    *p.s.memory.lock().unwrap() = Some(backup);
    for i in 1..=3 {
        claude_writes(&p.b.dir, "other.md", &format!("Afternoon edit {i}, on B."));
        p.b.sync();
        assert_eq!(p.b.problem(), None);
    }
    p.a.sync();
    assert!(all_texts(&p.a).contains("Morning edit 3, on A."), "{:?}", p.a.names());
    assert!(all_texts(&p.a).contains("Afternoon edit 3, on B."));
    // A server that keeps one device's push from the other, the revisions caught up.
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    claude_writes(&p.a.dir, "other.md", "Other.");
    p.start();
    let stale = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "plan.md", "Version two, on A.");
    p.a.sync();
    let newest = p.s.memory.lock().unwrap().clone().unwrap();
    *p.s.memory.lock().unwrap() = Some(stale);
    claude_writes(&p.b.dir, "other.md", "Other, on B.");
    p.b.sync();
    p.s.memory.lock().unwrap().as_mut().unwrap().1 = newest.1 + 1;
    p.a.sync();
    assert!(all_texts(&p.a).contains("Version two, on A."), "{:?}", p.a.names());
}

/// #849: an answer counts for the round that met its question only.
#[test]
fn an_answer_whose_question_is_gone_makes_nothing_anew() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    let rev = p.s.memory.lock().unwrap().as_ref().unwrap().1;
    let (row, _) = p.s.memory.lock().unwrap().clone().unwrap();
    *p.s.memory.lock().unwrap() = None;
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Gone));
    // The user answers while the server is out of reach, then it is back with its notes.
    p.s.answer_memory_get(|| Err(SyncError::Network));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Offline));
    *p.s.memory_get_override.lock().unwrap() = None;
    *p.s.memory.lock().unwrap() = Some((row, rev));
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    p.b.sync();
    assert_eq!(p.a.problem(), None);
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts, "no notes made anew");
    assert_eq!(p.b.names(), ["plan.md"], "no copies anywhere");
}

/// #849: the base knows every device's last push of the copy it agreed on, also
/// one it only pulled, and its own one that landed with its answer lost.
#[test]
fn a_restore_from_before_a_push_this_device_only_pulled_or_never_heard_back_keeps_it() {
    // Three devices: C edits, A only pulls it, the server goes back to before that.
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let app = checkout(&base.join("code").join("app"));
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = mem_device(&s, &c, &base.join("A"), &app);
    let b = mem_device(&s, &c, &base.join("B"), &app);
    let third = mem_device(&s, &c, &base.join("C"), &app);
    claude_writes(&a.dir, "plan.md", "Version one.");
    claude_writes(&a.dir, "other.md", "Other.");
    setup(&a.d, PASS);
    for m in [&b, &third] {
        assert!(m.d.mgr.unlock(PASS, Secret::Passphrase));
        m.sync();
    }
    a.sync();
    let backup = s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&third.dir, "plan.md", "Version two, on C.");
    third.sync();
    a.sync();
    assert!(a.note("plan.md").unwrap().contains("Version two, on C."));
    let newest = s.memory.lock().unwrap().clone().unwrap();
    *s.memory.lock().unwrap() = Some(backup);
    claude_writes(&b.dir, "other.md", "Other, on B.");
    b.sync();
    s.memory.lock().unwrap().as_mut().unwrap().1 = newest.1 + 1;
    a.sync();
    assert!(all_texts(&a).contains("Version two, on C."), "{:?}", a.names());
    // A's push lands, its answer is lost; the next sync only pulls it; then the server goes back.
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    claude_writes(&p.a.dir, "other.md", "Other.");
    p.start();
    let before = p.a.d.vaults.memory.lock().unwrap().get(ACCOUNT).cloned().unwrap();
    let backup = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "plan.md", "Version two, on A.");
    p.a.sync();
    let newest = p.s.memory.lock().unwrap().clone().unwrap();
    p.a.d.vaults.memory.lock().unwrap().insert(ACCOUNT.to_owned(), before);
    p.a.sync();
    assert_eq!(p.a.problem(), None);
    *p.s.memory.lock().unwrap() = Some(backup);
    claude_writes(&p.b.dir, "other.md", "Other, on B.");
    p.b.sync();
    p.s.memory.lock().unwrap().as_mut().unwrap().1 = newest.1 + 1;
    p.a.sync();
    assert!(all_texts(&p.a).contains("Version two, on A."), "{:?}", p.a.names());
}

/// #849: a change of the row alone on the device that spells a
/// note otherwise than the vault goes out and stays in its `MEMORY.md`, its file older than the
/// vault's note, and once more after that device was the last to change the note's text.
#[test]
fn a_row_changed_alone_where_the_note_is_spelt_otherwise_goes_out_and_is_not_put_back() {
    let p = pair();
    let note = "---\nname: Role\ndescription: the role\n---\nA data engineer.\n";
    let changed = note.replace("A data engineer.", "A data engineer, now lead.");
    // B's file is the older one.
    p.b.switch("ws:w1", false);
    fs::write(p.b.dir.join("role.md"), note).unwrap();
    fs::write(p.b.dir.join("MEMORY.md"), "- [Role](role.md) — the role\n").unwrap();
    fs::write(p.a.dir.join("Role.md"), note).unwrap();
    fs::write(p.a.dir.join("MEMORY.md"), "- [Role](Role.md) — the role\n").unwrap();
    p.start();
    p.b.switch("ws:w1", true);
    p.b.sync();
    for (hook, edit) in [("the role, now lead", false), ("B's new hook", true)] {
        if edit {
            fs::write(p.b.dir.join("role.md"), &changed).unwrap();
            p.b.sync();
            p.a.sync();
            assert_eq!(p.a.note("Role.md").unwrap(), changed);
        }
        // Claude on B rewrites the row alone.
        let puts = p.s.memory_puts.load(Ordering::SeqCst);
        fs::write(p.b.dir.join("MEMORY.md"), format!("- [Role](role.md) — {hook}\n")).unwrap();
        p.b.sync();
        assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts + 1, "{hook}: it goes out");
        assert_eq!(p.b.index(), format!("- [Role](role.md) — {hook}\n"), "not put back");
        p.a.sync();
        assert_eq!(p.a.index(), format!("- [Role](Role.md) — {hook}\n"));
    }
    assert_eq!(p.a.names(), ["Role.md"]);
    assert_eq!(p.b.names(), ["role.md"]);
}

/// #849: an answer is for the round it starts. One that never
/// got to its question (the server out of reach) is not left for a later round's other question.
#[test]
fn an_answer_does_not_outlive_the_round_it_was_given_for() {
    let p = pair();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    let old = p.s.memory.lock().unwrap().clone().unwrap();
    claude_writes(&p.a.dir, "plan.md", "Version two.");
    p.a.sync();
    let newest = p.s.memory.lock().unwrap().clone().unwrap();
    // The server loses the notes, and the user answers while it cannot be reached.
    *p.s.memory.lock().unwrap() = None;
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Gone));
    p.s.answer_memory_get(|| Err(SyncError::Network));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Offline));
    *p.s.memory_get_override.lock().unwrap() = None;
    // Later it serves an older copy, under a revision it never had: asked anew.
    *p.s.memory.lock().unwrap() = Some((old.0, newest.1 + 10));
    let puts = p.s.memory_puts.load(Ordering::SeqCst);
    p.a.sync();
    assert_eq!(p.a.problem(), Some(MemoryProblem::Older));
    assert_eq!(p.s.memory_puts.load(Ordering::SeqCst), puts, "nothing is pushed");
    // Answered for that round, it counts.
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), None);
    assert!(p.a.note("plan.md").unwrap().contains("Version two."));
}

/// #849: the notes another device made anew are a making this
/// device never saw, so it joins them whatever their stamp, also where its own last push was
/// stamped above the maker's clock.
#[test]
fn notes_made_anew_by_a_device_whose_clock_is_behind_are_joined_without_asking() {
    let (p, c) = pair_clock();
    claude_writes(&p.a.dir, "plan.md", "Version one.");
    p.start();
    // B's clock runs ahead, and it pushes after A's last pull.
    c.store(10_000_000, Ordering::SeqCst);
    claude_writes(&p.b.dir, "plan.md", "Version two, on B.");
    p.b.sync();
    // The server loses both rows. A is back first, its clock behind B's last stamp.
    c.store(2_000, Ordering::SeqCst);
    *p.s.blob.lock().unwrap() = None;
    *p.s.memory.lock().unwrap() = None;
    p.a.sync();
    assert_eq!((p.a.d.status(), p.a.problem()), (Status::Synced, Some(MemoryProblem::Gone)));
    p.a.d.mgr.memory_use_mine();
    assert_eq!(p.a.problem(), None);
    // B joins them, and goes on in that making.
    for _ in 0..2 {
        p.b.sync();
        assert_eq!(p.b.problem(), None);
    }
    assert!(all_texts(&p.b).contains("Version two, on B."), "{:?}", p.b.names());
    assert!(all_texts(&p.b).contains("Version one."));
    p.a.sync();
    assert_eq!(p.a.problem(), None);
    assert_eq!(p.a.names(), p.b.names());
}

/// The memory folders as after a restart that mounted the volumes in another order: the same
/// folders on a volume of another number.
struct Remount {
    profiles: Vec<Profile>,
}

impl MemoryDisk for Remount {
    fn profiles(&self, _: &Config) -> Vec<Profile> {
        self.profiles.clone()
    }
    fn home(&self) -> String {
        String::new()
    }
    fn find(&self, key: &str, profile: &str, config: &Config, profiles: &[Profile]) -> Found {
        match folders::find(key, profile, config, profiles, "") {
            Found::Here(f) => Found::Here(MemoryFolder { disk: "remounted".into(), ..f }),
            found => found,
        }
    }
}

/// #849: the volume's number is no part of a folder's lasting
/// identity, so a restart that numbers it otherwise is no folder made again: a note deleted here
/// still goes everywhere, and nothing is joined back.
#[test]
fn a_volume_numbered_otherwise_after_a_restart_is_the_same_memory_folder() {
    let p = pair();
    claude_writes(&p.a.dir, "old.md", "Old idea.");
    claude_writes(&p.a.dir, "keep.md", "Kept.");
    p.start();
    claude_deletes(&p.b.dir, "old.md");
    let mut deps = p.b.d.deps.clone();
    deps.memory = Some(Arc::new(Remount { profiles: p.b.disk.profiles.clone() }));
    let b = SyncManager::new(deps);
    b.set_account(Some(ACCOUNT));
    assert!(b.unlock(PASS, Secret::Passphrase));
    b.sync_now();
    p.a.sync();
    let keep = vec!["keep.md".to_owned()];
    assert_eq!((p.a.names(), p.b.names()), (keep.clone(), keep));
}
