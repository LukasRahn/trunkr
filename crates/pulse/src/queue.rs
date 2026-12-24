//! The per-pane prompt queue (Electron's `src/shared/prompt-queue.ts` and
//! `src/main/prompt-queue-store.ts` at 1d9af70f): follow-up tasks a pane's agent picks up on its
//! own. The hook delivers one at each Stop as Claude Code's own `decision: "block"`, never by
//! typing into the pty.
//!
//! One file per entry in a per-pane folder: this app appends and the hook (another process) pops,
//! with no lock between them. Creating and deleting distinct files has no window in which an
//! append is lost, as a read-modify-write of one list would have. The folder lives under the
//! instance's `prompt-queue/<key>` root (`MANIFOLD_QUEUE_DIR`), never in the repo or Claude's
//! config, so a queue survives an account switch.
//!
//! A loop entry (#291) is delivered again at every Stop, until the agent's answer ends on
//! [`LOOP_DONE_TOKEN`] or its rounds are used up. It stays one file per entry, and nobody
//! reads-modifies-writes anything:
//! - `<base>.txt`: the prompt, as any entry;
//! - `<base>.loop.json`: goal and cap, written once by this app BEFORE the `.txt` exists, so the
//!   hook never sees a loop without what makes it one;
//! - `<base>.round-<k>`: one empty marker per delivered round, made by the hook only.
//!
//! None of those names is an entry's. `hook.cjs` carries its own copy of the names, the cap and
//! the token (it runs outside the build); `hook.test.mjs` runs it on the files this module writes.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use manifold_config::paths::{create_private_dir, is_safe_id};
use manifold_core::js::js_space;
use serde_json::{Value, json};

/// Enough for a paragraph of instructions, too little to fill a disk.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;
/// The queue is a short follow-up list, not a backlog.
pub const MAX_QUEUE_LENGTH: usize = 20;
/// What the hook writes into a pane's queue folder at SessionStart (the same name in hook.cjs).
pub const SESSION_START_FILE: &str = "session-started.json";
/// A Pulse state is a few hundred bytes; anything far beyond was not written by the hook.
const MAX_SESSION_START_BYTES: u64 = 4096;

/// The hard limit on a loop's rounds, whatever a file says (the same number in hook.cjs).
pub const LOOP_MAX_ROUNDS: u32 = 10;
pub const LOOP_DEFAULT_ROUNDS: u32 = 5;
/// One line of intent, not a spec. In UTF-16 units, as the hook's `slice` counts.
pub const MAX_LOOP_GOAL: usize = 200;
/// The line that ends a loop (the same word in hook.cjs).
pub const LOOP_DONE_TOKEN: &str = "MANIFOLD-LOOP-DONE";

/// What makes an entry a loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopSpec {
    pub goal: String,
    pub max: u32,
}

/// A queued prompt: its file name, its text and, for a loop, its spec and the rounds delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub text: String,
    pub looping: Option<LoopSpec>,
    pub rounds: u32,
}

/// A goal and a cap as typed, or as read from a file: one line of the goal and a cap within the
/// limit; `None` without a goal.
pub fn normalize_loop(goal: &str, max: u32) -> Option<LoopSpec> {
    let words: Vec<&str> = goal.split(js_space).filter(|w| !w.is_empty()).collect();
    let mut units = 0;
    let keep = |c: &char| {
        units += c.len_utf16();
        units <= MAX_LOOP_GOAL
    };
    let goal: String = words.join(" ").chars().take_while(keep).collect();
    (!goal.is_empty()).then_some(LoopSpec { goal, max: max.clamp(1, LOOP_MAX_ROUNDS) })
}

fn base_of(entry: &str) -> &str {
    entry.strip_suffix(".txt").unwrap_or(entry)
}

fn meta_name(entry: &str) -> String {
    format!("{}.loop.json", base_of(entry))
}

/// A `.loop.json` as a spec, its cap held to the limit again: the file is not this app's alone.
fn parse_meta(raw: &str) -> Option<LoopSpec> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let max = v.get("max").and_then(Value::as_f64).filter(|n| n.is_finite());
    let max = max.map_or(LOOP_DEFAULT_ROUNDS, |n| n.clamp(1.0, LOOP_MAX_ROUNDS as f64) as u32);
    normalize_loop(v.get("goal")?.as_str()?, max)
}

/// How many rounds of `entry` were delivered, from the folder's listing.
fn rounds_done(entry: &str, files: &[String]) -> u32 {
    let prefix = format!("{}.round-", base_of(entry));
    let is_round = |f: &&String| {
        f.strip_prefix(&prefix)
            .is_some_and(|k| (1..=2).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_digit()))
    };
    files.iter().filter(is_round).count() as u32
}

/// What belongs to `entry` besides the entry: its meta and its round markers.
fn sidecars(entry: &str, files: &[String]) -> Vec<String> {
    let (meta, rounds) = (meta_name(entry), format!("{}.round-", base_of(entry)));
    files.iter().filter(|f| **f == meta || f.starts_with(&rounds)).cloned().collect()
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

fn files_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect()
}

fn names_in(dir: &Path) -> Vec<String> {
    sort_entries(files_in(dir))
}

/// Every queued prompt of a pane, in delivery order; none for a missing folder or a bad id.
pub fn list(root: &Path, pane_id: &str) -> Vec<Entry> {
    let Some(dir) = pane_dir(root, pane_id) else { return Vec::new() };
    let files = files_in(&dir);
    let read = |name: String| {
        let text = fs::read_to_string(dir.join(&name)).ok()?;
        let meta = fs::read_to_string(dir.join(meta_name(&name))).ok();
        let looping = meta.and_then(|raw| parse_meta(&raw));
        Some(Entry { rounds: rounds_done(&name, &files), text, looping, name })
    };
    sort_entries(files.iter().cloned()).into_iter().filter_map(read).collect()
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
/// refused with the words the pane shows, never trimmed: the user typed it and should know.
pub fn enqueue(root: &Path, pane_id: &str, text: &str) -> Result<String, String> {
    append(root, pane_id, text, None)
}

/// [`enqueue`], as a loop.
pub fn enqueue_loop(
    root: &Path,
    pane_id: &str,
    text: &str,
    spec: &LoopSpec,
) -> Result<String, String> {
    append(root, pane_id, text, Some(spec))
}

fn append(
    root: &Path,
    pane_id: &str,
    text: &str,
    looping: Option<&LoopSpec>,
) -> Result<String, String> {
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
        return Err(format!("This pane already has {MAX_QUEUE_LENGTH} queued prompts"));
    }
    let name = next_entry_name(&existing, &random_suffix());
    // The meta first: seen without it, a loop would run once as a plain prompt and be gone.
    let meta = dir.join(meta_name(&name));
    if let Some(spec) = looping {
        create(&meta, &json!({"goal": spec.goal, "max": spec.max}).to_string())?;
    }
    if let Err(e) = create(&dir.join(&name), body) {
        if looping.is_some() {
            let _ = fs::remove_file(&meta);
        }
        return Err(e);
    }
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
    fs::remove_file(dir.join(name)).map_err(|e| e.to_string())?;
    // Best effort: without its `.txt` a loop's other files are inert.
    for file in sidecars(name, &files_in(&dir)) {
        let _ = fs::remove_file(dir.join(file));
    }
    Ok(())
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

/// Drops a pane's whole queue: on Clear, and when the pane closes for good. Best effort.
pub fn clear(root: &Path, pane_id: &str) {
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
        clear(root.path(), "p1");
        assert!(!root.path().join("p1").exists());
        assert!(list(root.path(), "gone").is_empty());
    }

    /// #510: a queued prompt is the user's alone, and so is every folder made for it; a pane
    /// folder made wider before (by the hook) is narrowed.
    #[cfg(unix)]
    #[test]
    fn queued_prompts_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".manifold").join("prompt-queue").join("key");
        let spec = LoopSpec { goal: "green".into(), max: 2 };
        let entry = enqueue_loop(&root, "p1", "run the tests", &spec).unwrap();
        let dir = root.join("p1");
        for folder in [home.path().join(".manifold"), root.clone(), dir.clone()] {
            assert_eq!(mode(&folder), 0o700, "{folder:?}");
        }
        assert_eq!(mode(&dir.join(&entry)), 0o600);
        assert_eq!(mode(&dir.join(meta_name(&entry))), 0o600);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        enqueue(&root, "p1", "then lint").unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn enqueue_refuses_with_words() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(enqueue(root.path(), "p1", "   "), Err("Nothing to queue".to_string()));
        let long = "x".repeat(MAX_PROMPT_BYTES + 1);
        let too_long = Err("That prompt is too long to queue".to_string());
        assert_eq!(enqueue(root.path(), "p1", &long), too_long);
        assert_eq!(enqueue(root.path(), "../x", "hi"), Err("Invalid pane id".to_string()));
        for i in 0..MAX_QUEUE_LENGTH {
            enqueue(root.path(), "p1", &format!("task {i}")).unwrap();
        }
        let full = enqueue(root.path(), "p1", "one more");
        assert_eq!(full, Err("This pane already has 20 queued prompts".to_string()));
    }

    fn spec(goal: &str, max: u32) -> LoopSpec {
        LoopSpec { goal: goal.into(), max }
    }

    #[test]
    fn a_loop_needs_a_goal_of_one_line_and_a_cap_within_the_limit() {
        assert_eq!(normalize_loop("  \n\t ", 3), None);
        assert_eq!(normalize_loop(" all\n tests\u{a0}pass ", 3), Some(spec("all tests pass", 3)));
        assert_eq!(normalize_loop("x", 0), Some(spec("x", 1)));
        assert_eq!(normalize_loop("x", 99), Some(spec("x", LOOP_MAX_ROUNDS)));
        let cut = normalize_loop(&"x".repeat(MAX_LOOP_GOAL + 1), 1).unwrap().goal;
        assert_eq!(cut.len(), MAX_LOOP_GOAL);
        // Emoji are two units each, as the hook's `slice` counts them; none is cut in half.
        let emoji = normalize_loop(&"😀".repeat(MAX_LOOP_GOAL), 1).unwrap().goal;
        assert_eq!(emoji.chars().count(), MAX_LOOP_GOAL / 2);
    }

    #[test]
    fn a_hand_edited_meta_is_held_to_the_limit_and_junk_is_no_loop() {
        assert_eq!(parse_meta(r#"{"goal":"g","max":99}"#), Some(spec("g", LOOP_MAX_ROUNDS)));
        assert_eq!(parse_meta(r#"{"goal":"g","max":2.9}"#), Some(spec("g", 2)));
        assert_eq!(parse_meta(r#"{"goal":"g"}"#), Some(spec("g", LOOP_DEFAULT_ROUNDS)));
        assert_eq!(parse_meta(r#"{"goal":"g","max":"x"}"#), Some(spec("g", LOOP_DEFAULT_ROUNDS)));
        for junk in ["", "{", "null", "[]", r#"{"max":3}"#, r#"{"goal":"  ","max":3}"#] {
            assert_eq!(parse_meta(junk), None, "{junk}");
        }
    }

    #[test]
    fn a_loop_lists_its_rounds_and_goes_whole() {
        let root = tempfile::tempdir().unwrap();
        let name = enqueue_loop(root.path(), "p1", " retry ", &spec("green", 4)).unwrap();
        let plain = enqueue(root.path(), "p1", "after it").unwrap();
        let dir = root.path().join("p1");
        let base = base_of(&name);
        for marker in ["round-1", "round-2", "round-x", "round-123"] {
            fs::write(dir.join(format!("{base}.{marker}")), "").unwrap();
        }

        let listed = list(root.path(), "p1");
        assert_eq!(listed.len(), 2, "a loop's files are no entries");
        assert_eq!(listed[0].text, "retry");
        assert_eq!(listed[0].looping, Some(spec("green", 4)));
        assert_eq!(listed[0].rounds, 2, "only a number of one or two digits is a round");
        assert_eq!(listed[1].looping, None);
        let on_disk = fs::read_to_string(dir.join(format!("{base}.loop.json"))).unwrap();
        assert_eq!(on_disk, r#"{"goal":"green","max":4}"#);

        remove(root.path(), "p1", &name).unwrap();
        let left: Vec<String> = files_in(&dir);
        assert_eq!(left, [plain], "every file of the loop goes, and no other");
    }

    #[test]
    fn a_loop_refused_leaves_no_meta_behind() {
        let root = tempfile::tempdir().unwrap();
        assert!(enqueue_loop(root.path(), "p1", "  ", &spec("g", 1)).is_err());
        assert!(files_in(&root.path().join("p1")).is_empty());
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
