//! The per-pane prompt queue: follow-up tasks a pane's agent picks up on its own. The hook delivers
//! one at each Stop as Claude Code's own `decision: "block"`, never by typing into the pty.
//!
//! One file per entry in a per-pane folder: this app appends and the hook (another process) pops,
//! with no lock between them. Creating and deleting distinct files has no window in which an
//! append is lost, as a read-modify-write of one list would have. The folder lives under the
//! instance's `prompt-queue/<key>` root ([`trunkr_core::names::QUEUE_DIR_VAR`]), never in the repo
//! or Claude's config, so a queue survives an account switch.
//!
//! The hook's half ([`take`] and what follows it) keeps to the folder it was given: the app resolved
//! and vouched for it.

use std::borrow::Cow;
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io::ErrorKind::NotFound;
#[cfg(unix)]
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use trunkr_config::paths::{create_private_dir, is_safe_id};
use trunkr_core::js::js_space;

/// Enough for a paragraph of instructions, too little to fill a disk.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;
/// The queue is a short follow-up list, not a backlog.
pub const MAX_QUEUE_LENGTH: usize = 20;
/// What the hook writes into a pane's queue folder at SessionStart. An older hook that still runs
/// knows this name and the next one.
pub const SESSION_START_FILE: &str = "session-started.json";
/// The id of the Claude Code session a pane is in, for the hook: a `claude` that agent starts
/// inherits the folder, and takes nothing out of it.
const SESSION_FILE: &str = "session-id";
/// A Pulse state is a few hundred bytes; anything far beyond was not written by the hook.
const MAX_SESSION_START_BYTES: u64 = 4096;

/// A queued prompt: its file name and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub text: String,
}

/// Whether a file name is one of ours, `<10 digits>-<6 of a-z0-9>.txt`. Anything else in the
/// folder is ignored, never taken for a prompt.
pub fn is_entry_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 21
        && b[..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'-'
        && b[11..17].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && &b[17..] == b".txt"
}

/// Our entries in delivery order: the zero-padded number makes the plain byte order the numeric
/// one; the random suffix keeps two appends in the same tick apart.
pub fn sort_entries(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut ours: Vec<String> = names.into_iter().filter(|n| is_entry_name(n)).collect();
    ours.sort();
    ours
}

/// A fresh name that sorts after every existing one; `suffix` is 6 of `a-z0-9`.
pub fn next_entry_name(existing: &[String], suffix: &str) -> String {
    let seq = |n: &String| n[..10].parse::<u64>().unwrap_or(0);
    let max = existing.iter().filter(|n| is_entry_name(n)).map(seq).max().unwrap_or(0);
    format!("{:010}-{suffix}.txt", max + 1)
}

/// A pane's queue folder under `root`, or `None` for an id that is no pane id.
pub fn pane_dir(root: &Path, pane_id: &str) -> Option<PathBuf> {
    is_safe_id(pane_id).then(|| root.join(pane_id))
}

fn names_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    sort_entries(entries.filter_map(|e| e.ok()?.file_name().into_string().ok()))
}

/// Every queued prompt of a pane, in delivery order; none for a missing folder or a bad id.
pub fn list(root: &Path, pane_id: &str) -> Vec<Entry> {
    let Some(dir) = pane_dir(root, pane_id) else { return Vec::new() };
    let read = |name: String| {
        let text = fs::read_to_string(dir.join(&name)).ok()?;
        Some(Entry { name, text })
    };
    names_in(&dir).into_iter().filter_map(read).collect()
}

/// Writes a new file, never over an existing one: a name taken means another prompt, and losing
/// that one would be worse than refusing this one. Only this user may read it.
fn create(path: &Path, body: &str) -> Result<(), String> {
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut file = open.open(path).map_err(|e| e.to_string())?;
    file.write_all(body.as_bytes()).map_err(|e| e.to_string())
}

/// Appends a prompt and answers its file name. An empty or oversized prompt, or a full queue, is
/// refused with the words the pane shows, never trimmed: the user typed it and should know. What
/// the system says of a file that could not be written is an owned text, which may not be English.
pub fn enqueue(root: &Path, pane_id: &str, text: &str) -> Result<String, Cow<'static, str>> {
    let body = text.trim();
    if body.is_empty() {
        return Err("Nothing to queue".into());
    }
    if body.len() > MAX_PROMPT_BYTES {
        return Err("That prompt is too long to queue".into());
    }
    let dir = pane_dir(root, pane_id).ok_or("Invalid pane id")?;
    // Owner-only: another user on the machine must not read what the user queued (#510).
    create_private_dir(&dir).map_err(|e| e.to_string())?;
    let existing = names_in(&dir);
    if existing.len() >= MAX_QUEUE_LENGTH {
        // `MAX_QUEUE_LENGTH`, as a test holds.
        return Err("This pane already has 20 queued prompts".into());
    }
    let name = next_entry_name(&existing, &random_suffix());
    create(&dir.join(&name), body)?;
    Ok(name)
}

/// Six hex digits, different from call to call.
fn random_suffix() -> String {
    let n = RandomState::new().hash_one(SystemTime::now());
    format!("{:06x}", n & 0xff_ffff)
}

/// Drops one queued prompt. A name that is not one of ours is refused, so this never deletes any
/// other file.
pub fn remove(root: &Path, pane_id: &str, name: &str) -> Result<(), String> {
    if !is_entry_name(name) {
        return Err("Invalid queue entry".into());
    }
    let dir = pane_dir(root, pane_id).ok_or("Invalid pane id")?;
    fs::remove_file(dir.join(name)).map_err(|e| e.to_string())
}

/// When the agent in a pane last reported its start, and the state it reported as the hook wrote
/// it (for [`crate::parse_pulse_osc`]). `None` when there is none or it is not what the hook
/// writes.
pub fn read_session_start(root: &Path, pane_id: &str) -> Option<(SystemTime, String)> {
    let file = pane_dir(root, pane_id)?.join(SESSION_START_FILE);
    let meta = fs::metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > MAX_SESSION_START_BYTES {
        return None;
    }
    Some((meta.modified().ok()?, fs::read_to_string(&file).ok()?))
}

/// Keeps `session` as the one the pane is in; `None`: none is known, and whoever asks first gets
/// the next prompt. Best effort.
pub fn note_session(root: &Path, pane_id: &str, session: Option<&str>) {
    let Some(dir) = pane_dir(root, pane_id) else { return };
    let file = dir.join(SESSION_FILE);
    let noted = match session {
        Some(id) => create_private_dir(&dir).and_then(|()| fs::write(&file, id)),
        None => fs::remove_file(&file),
    };
    if let Err(e) = noted.or_else(|e| (e.kind() == NotFound).then_some(()).ok_or(e)) {
        log::warn!("queue: {pane_id}'s session was not noted: {e}");
    }
}

/// The next prompt out of the pane's folder `dir`, for its agent. Its file goes before the prompt is
/// handed over: one that stayed would be delivered again at the next Stop, for good, which is worse
/// than a prompt lost. Of two hooks at the same moment one alone gets it.
pub(crate) fn take(dir: &Path) -> Option<String> {
    for name in names_in(dir) {
        let Some(text) = claim(&dir.join(name))? else { continue };
        let text = String::from_utf8_lossy(&text);
        if !text.chars().all(js_space) {
            return Some(text.into_owned());
        }
    }
    None
}

/// A prompt's bytes, its file deleted: `Some(None)` for one that cannot be read, `None` for one that
/// another hook takes, or that cannot be deleted.
///
/// On a Mac's disk two that delete a file at once can both be told that they did. So whoever takes
/// it has its lock until it is gone, and whoever gets the lock after that finds no file. A disk
/// that knows no locks leaves it at the delete.
#[cfg(unix)]
fn claim(file: &Path) -> Option<Option<Vec<u8>>> {
    let Ok(mut ours) = fs::File::open(file) else { return Some(None) };
    if matches!(ours.try_lock(), Err(fs::TryLockError::WouldBlock)) || !file.exists() {
        return None;
    }
    let mut text = Vec::new();
    if ours.read_to_end(&mut text).is_err() {
        return Some(None);
    }
    fs::remove_file(file).ok().map(|()| Some(text))
}

/// The same on Windows, where two that delete a file at once are both told that they did too: here
/// only one can open it to delete it, which happens as it is closed. It can still be read
/// meanwhile. Of a link the link goes, never the file it names.
#[cfg(windows)]
fn claim(file: &Path) -> Option<Option<Vec<u8>>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, GENERIC_READ};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    let mut open = fs::OpenOptions::new();
    open.access_mode(GENERIC_READ | DELETE).share_mode(FILE_SHARE_READ);
    match open.custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT).open(file) {
        Ok(_ours) => Some(fs::read(file).ok()),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => None,
        Err(_) => Some(None),
    }
}

/// Whether `session` is the one the pane with the folder `dir` is in ([`note_session`]). While the app
/// has not heard of one, any is.
pub(crate) fn is_panes_session(dir: &Path, session: &str) -> bool {
    let noted = fs::read_to_string(dir.join(SESSION_FILE)).unwrap_or_default();
    noted.trim().is_empty() || noted.trim() == session
}

/// Leaves the status `state` of an agent that just started, for [`read_session_start`].
pub(crate) fn note_start(dir: &Path, state: &str) {
    let _ = create_private_dir(dir).and_then(|()| fs::write(dir.join(SESSION_START_FILE), state));
}

/// The session is over: what says that it started goes.
pub(crate) fn forget_start(dir: &Path) {
    let _ = fs::remove_file(dir.join(SESSION_START_FILE));
}

/// Drops every queued prompt of a pane.
pub fn clear(root: &Path, pane_id: &str) {
    let Some(dir) = pane_dir(root, pane_id) else { return };
    for name in names_in(&dir) {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// Drops all that is kept for a pane, which closed for good. Best effort.
pub fn forget(root: &Path, pane_id: &str) {
    if let Some(dir) = pane_dir(root, pane_id) {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_our_names_count_and_they_sort_numerically() {
        assert!(is_entry_name("0000000001-abc123.txt"));
        let bad = ["1-abc123.txt", "0000000001-ABC123.txt", "0000000001-abc12.txt", "x.txt"];
        for name in bad {
            assert!(!is_entry_name(name), "{name}");
        }
        assert!(!is_entry_name("0000000001-abc123.txt.bak"));
        let mixed = names(&["0000000010-aaaaaa.txt", "notes.md", "0000000002-zzzzzz.txt"]);
        assert_eq!(sort_entries(mixed), ["0000000002-zzzzzz.txt", "0000000010-aaaaaa.txt"]);
    }

    #[test]
    fn a_new_name_sorts_after_every_existing_one() {
        assert_eq!(next_entry_name(&[], "abc123"), "0000000001-abc123.txt");
        let existing = names(&["0000000007-aaaaaa.txt", "0000000003-bbbbbb.txt", "junk"]);
        assert_eq!(next_entry_name(&existing, "cccccc"), "0000000008-cccccc.txt");
    }

    #[test]
    fn pane_ids_never_leave_the_root() {
        let root = Path::new("q");
        assert_eq!(pane_dir(root, "p-1"), Some(root.join("p-1")));
        let long = "a".repeat(65);
        for bad in ["", "..", "a/b", "a\\b", "a.b", long.as_str()] {
            assert_eq!(pane_dir(root, bad), None, "{bad}");
        }
    }

    /// A link in the queue goes, the file it names stays.
    #[test]
    fn a_link_takes_no_file_along() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;
        let root = tempfile::tempdir().unwrap();
        let (dir, notes) = (root.path().join("p1"), root.path().join("notes.txt"));
        fs::create_dir(&dir).unwrap();
        fs::write(&notes, "my notes").unwrap();
        let link = dir.join(next_entry_name(&[], "abcdef"));
        // Windows lets a user make links only in developer mode.
        if symlink(&notes, &link).is_err() && cfg!(windows) {
            return;
        }
        assert_eq!(take(&dir).as_deref(), Some("my notes"));
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(&notes).unwrap(), b"my notes");
    }

    /// Every event has a process of its own, and two can come at the same moment.
    #[test]
    fn a_prompt_is_handed_over_once() {
        let root = tempfile::tempdir().unwrap();
        for _ in 0..50 {
            enqueue(root.path(), "p1", "run the tests").unwrap();
            let (dir, start) = (root.path().join("p1"), std::sync::Barrier::new(4));
            let took = || {
                start.wait();
                take(&dir)
            };
            let took: Vec<_> = std::thread::scope(|s| {
                let hooks = [(); 4].map(|()| s.spawn(took));
                hooks.into_iter().filter_map(|hook| hook.join().unwrap()).collect()
            });
            assert_eq!(took, ["run the tests"]);
        }
    }

    /// What another hook is taking right now is that one's, whatever this one's delete would say.
    #[cfg(unix)]
    #[test]
    fn a_prompt_another_hook_takes_is_left_to_it() {
        let root = tempfile::tempdir().unwrap();
        let name = enqueue(root.path(), "p1", "run the tests").unwrap();
        let dir = root.path().join("p1");
        let other = fs::File::open(dir.join(&name)).unwrap();
        other.try_lock().unwrap();
        assert_eq!(take(&dir), None);
        assert_eq!(names_in(&dir), [name], "it deleted the other one's");
        drop(other);
        assert_eq!(take(&dir).as_deref(), Some("run the tests"));
        assert_eq!(take(&dir), None);
    }

    #[test]
    fn enqueue_list_remove_and_clear() {
        let root = tempfile::tempdir().unwrap();
        let first = enqueue(root.path(), "p1", "  run the tests  ").unwrap();
        let second = enqueue(root.path(), "p1", "then lint").unwrap();
        assert!(first < second);
        let texts: Vec<String> = list(root.path(), "p1").into_iter().map(|e| e.text).collect();
        assert_eq!(texts, ["run the tests", "then lint"]);
        fs::write(root.path().join("p1").join("stray.txt"), "not a prompt").unwrap();
        assert_eq!(list(root.path(), "p1").len(), 2);
        remove(root.path(), "p1", &first).unwrap();
        assert_eq!(list(root.path(), "p1")[0].name, second);
        assert!(remove(root.path(), "p1", "stray.txt").is_err());
        assert!(root.path().join("p1").join("stray.txt").exists());
        note_session(root.path(), "p1", Some("sid-1"));
        clear(root.path(), "p1");
        assert!(list(root.path(), "p1").is_empty());
        let session = root.path().join("p1").join(SESSION_FILE);
        assert_eq!(fs::read_to_string(&session).unwrap(), "sid-1", "its agent is there still");
        note_session(root.path(), "p1", None);
        assert!(!session.exists());
        forget(root.path(), "p1");
        assert!(!root.path().join("p1").exists());
        assert!(list(root.path(), "gone").is_empty());
    }

    /// #510: a queued prompt is the user's alone, and so is every folder made for it; a pane
    /// folder made wider before (by the hook) is narrowed.
    #[cfg(unix)]
    #[test]
    fn queued_prompts_are_private() {
        use std::os::unix::fs::PermissionsExt;
        use trunkr_core::names::HOME_DIR;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(HOME_DIR).join("prompt-queue").join("key");
        let entry = enqueue(&root, "p1", "run the tests").unwrap();
        let dir = root.join("p1");
        for folder in [home.path().join(HOME_DIR), root.clone(), dir.clone()] {
            assert_eq!(mode(&folder), 0o700, "{folder:?}");
        }
        assert_eq!(mode(&dir.join(&entry)), 0o600);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        enqueue(&root, "p1", "then lint").unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn enqueue_refuses_with_words() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(enqueue(root.path(), "p1", "   "), Err("Nothing to queue".into()));
        let long = "x".repeat(MAX_PROMPT_BYTES + 1);
        let too_long = Err("That prompt is too long to queue".into());
        assert_eq!(enqueue(root.path(), "p1", &long), too_long);
        assert_eq!(enqueue(root.path(), "../x", "hi"), Err("Invalid pane id".into()));
        for i in 0..MAX_QUEUE_LENGTH {
            enqueue(root.path(), "p1", &format!("task {i}")).unwrap();
        }
        let full = enqueue(root.path(), "p1", "one more");
        let words = format!("This pane already has {MAX_QUEUE_LENGTH} queued prompts");
        assert_eq!(full, Err(words.into()));
    }

    /// An entry on disk with a goal to repeat until is a plain follow-up.
    #[test]
    fn a_goal_beside_an_entry_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let name = enqueue(root.path(), "p1", "retry").unwrap();
        let dir = root.path().join("p1");
        let base = name.strip_suffix(".txt").unwrap();
        fs::write(dir.join(format!("{base}.loop.json")), r#"{"goal":"green","max":4}"#).unwrap();
        fs::write(dir.join(format!("{base}.round-1")), "").unwrap();
        assert_eq!(list(root.path(), "p1"), [Entry { name, text: "retry".into() }]);
    }

    #[test]
    fn the_session_start_report_is_read_only_when_it_looks_like_the_hooks() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(read_session_start(root.path(), "p1"), None);
        let dir = root.path().join("p1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SESSION_START_FILE), r#"{"k":"ready"}"#).unwrap();
        assert_eq!(read_session_start(root.path(), "p1").unwrap().1, r#"{"k":"ready"}"#);
        fs::write(dir.join(SESSION_START_FILE), "x".repeat(5000)).unwrap();
        assert_eq!(read_session_start(root.path(), "p1"), None);
        assert_eq!(read_session_start(root.path(), "../p1"), None);
    }
}
