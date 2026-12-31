use super::*;
use serde_json::json;
use std::time::Duration;

const ONE: &str = "0197a111-0000-7000-8000-000000000001";
const TWO: &str = "0197a111-0000-7000-8000-000000000002";

fn home(agent: Agent, account: Option<&str>, folder: &Path) -> Home {
    Home { agent, account: account.map(str::to_owned), folder: folder.to_path_buf() }
}

/// A conversation of Claude Code's that began in `folder`, written `age` seconds ago.
fn claude(root: &Path, folder: &str, id: &str, rows: &[Value], age: u64) -> PathBuf {
    let dir = root.join("projects").join(mangle_project_dir(folder));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}.jsonl"));
    write(&file, rows, age);
    file
}

fn write(file: &Path, rows: &[Value], age: u64) {
    let text: Vec<String> = rows.iter().map(Value::to_string).collect();
    fs::write(file, text.join("\n") + "\n").unwrap();
    let at = SystemTime::now() - Duration::from_secs(age);
    File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
}

fn user(folder: &str, text: &str) -> Value {
    json!({"type": "user", "cwd": folder, "gitBranch": "main",
        "timestamp": "2026-12-30T10:00:00.000Z", "message": {"role": "user", "content": text}})
}

fn agent(text: &str) -> Value {
    json!({"type": "assistant", "timestamp": "2026-12-30T10:05:00.000Z",
        "message": {"content": [{"type": "text", "text": text}]}})
}

fn talks(homes: &[Home], near: Option<&[String]>) -> Vec<Talk> {
    logs(homes, near).iter().filter_map(read).collect()
}

#[test]
fn every_accounts_conversations_are_listed_newest_first_and_each_once() {
    let dir = tempfile::tempdir().unwrap();
    let (system, work) = (dir.path().join("system"), dir.path().join("work"));
    let title = |t: &str| json!({"type": "ai-title", "aiTitle": t, "sessionId": ONE});
    let old = [user("/code/shop", "Fix the login\nIt loops"), agent("Done"), title("Login loop")];
    claude(&system, "/code/shop", ONE, &old, 500);
    // It went on under the other account.
    let on = [&old[..], &[title("Login loop fixed")]].concat();
    claude(&work, "/code/shop", ONE, &on, 100);
    claude(&system, "/code/shop-old", TWO, &[user("/code/shop-old", "And the footer")], 50);
    // Files that are none, and one in which nobody said a word.
    let own = system.join("projects").join("-code-shop");
    fs::write(own.join("not an id.jsonl"), "{}").unwrap();
    fs::write(own.join("notes.txt"), "x").unwrap();
    claude(&system, "/code/shop", "empty", &[json!({"type": "mode", "mode": "normal"})], 1);
    let homes = [
        home(Agent::Claude, None, &system),
        home(Agent::Claude, Some("key"), &system),
        home(Agent::Claude, Some("work"), &work),
    ];
    let all = talks(&homes, None);
    let seen: Vec<_> =
        all.iter().map(|t| (&*t.title, t.log.account.as_deref(), &*t.folder)).collect();
    let want = [
        ("And the footer", None, "/code/shop-old"),
        ("Login loop fixed", Some("work"), "/code/shop"),
    ];
    assert_eq!(seen, want);
    assert_eq!(all[1].branch.as_deref(), Some("main"));
    assert_eq!(all[1].asked, "Fix the login");
    assert_eq!(all[1].at, 1_798_625_100_000);
    // Of one folder: `shop-old` looks as if it were below `shop`, which its rows deny.
    let near = ["/code/shop-old".to_owned()];
    assert_eq!(talks(&homes, Some(&near)).len(), 1);
}

#[test]
fn a_title_is_the_users_own_then_the_agents_then_what_was_asked() {
    let dir = tempfile::tempdir().unwrap();
    let titled = |rows: &[Value]| {
        claude(dir.path(), "/a", ONE, rows, 1);
        talks(&[home(Agent::Claude, None, dir.path())], None).pop().map(|t| t.title)
    };
    let took = crate::handoff::take_over_line("Codex", Path::new("a.md"));
    let mut rows = vec![
        json!({"type": "user", "isMeta": true, "cwd": "/a", "message": {"content": "Caveat"}}),
        user("/a", "<command-name>/clear</command-name>"),
    ];
    // Something was said, if not much.
    assert_eq!(titled(&rows).as_deref(), Some("/clear"));
    rows.push(user("/a", &took));
    rows.push(user("/a", "continue"));
    assert_eq!(titled(&rows).as_deref(), Some("/clear"));
    rows.push(json!({"type": "user", "cwd": "/a", "message": {"content": [
        {"type": "image", "source": {}}, {"type": "text", "text": "\n  Make it blue\nplease"}]}}));
    assert_eq!(titled(&rows).as_deref(), Some("Make it blue"));
    rows.push(json!({"type": "ai-title", "aiTitle": "A blue button"}));
    assert_eq!(titled(&rows).as_deref(), Some("A blue button"));
    rows.push(json!({"type": "custom-title", "customTitle": "Buttons"}));
    rows.push(json!({"type": "ai-title", "aiTitle": "Blue buttons"}));
    assert_eq!(titled(&rows).as_deref(), Some("Buttons"));
    // A picture before the first words, and no title yet.
    let picture = "A".repeat(200 * 1024);
    let rows = [json!({"type": "user", "cwd": "/a", "message": {"content": [
        {"type": "image", "source": {"data": picture}},
        {"type": "text", "text": "What is on it?"}]}})];
    assert_eq!(titled(&rows).as_deref(), Some("What is on it?"));
    let long = "word ".repeat(100);
    assert!(titled(&[user("/a", &long)]).unwrap().ends_with("word\u{2026}"));
    assert_eq!(titled(&[agent("nobody asked")]), None);
}

#[test]
fn a_conversation_goes_on_where_it_was_started() {
    let dir = tempfile::tempdir().unwrap();
    let homes = [home(Agent::Claude, None, dir.path())];
    let folder = |of: &str, rows: &[Value]| {
        claude(dir.path(), of, ONE, rows, 1);
        let got = talks(&homes, None).pop().unwrap().folder;
        fs::remove_dir_all(dir.path().join("projects")).unwrap();
        got
    };
    let went = [user("/a", "one two"), user("/a/web", "three")];
    assert_eq!(folder("/a", &went), "/a");
    // Brought along from a folder that is gone.
    let moved = [user("/a.worktrees/x", "one two"), user("/a", "three")];
    assert_eq!(folder("/a", &moved), "/a");
    assert_eq!(folder("/b", &moved), "/a.worktrees/x", "none of them: where it began");
}

fn codex_row(kind: &str, payload: Value) -> Value {
    json!({"timestamp": "2026-12-29T09:00:00.000Z", "type": kind, "payload": payload})
}

fn codex(root: &Path, id: &str, rows: &[Value], age: u64) -> PathBuf {
    let day = root.join("sessions/2026/12/29");
    fs::create_dir_all(&day).unwrap();
    let file = day.join(format!("rollout-2026-12-29T09-00-00-{id}.jsonl"));
    write(&file, rows, age);
    file
}

#[test]
fn codex_conversations_stand_beside_them() {
    let dir = tempfile::tempdir().unwrap();
    let says =
        |text: &str| codex_row("event_msg", json!({"type": "user_message", "message": text}));
    let meta = |id: &str, source: &str| {
        let git = json!({"branch": "fix"});
        codex_row(
            "session_meta",
            json!({"id": id, "cwd": "/code/shop", "source": source, "git": git}),
        )
    };
    let on = codex_row("turn_context", json!({"cwd": "/code/shop/web"}));
    let rows = [meta(ONE, "cli"), says("Draw a map"), on, says("and a legend")];
    codex(dir.path(), ONE, &rows, 10);
    codex(dir.path(), TWO, &[meta(TWO, "exec"), says("A script's own")], 5);
    let homes = [home(Agent::Codex, Some("team"), dir.path())];
    let all = talks(&homes, None);
    assert_eq!(all.len(), 1);
    assert_eq!((&*all[0].title, &*all[0].asked), ("Draw a map", "and a legend"));
    assert_eq!((&*all[0].folder, all[0].branch.as_deref()), ("/code/shop/web", Some("fix")));
    let named = json!({"id": ONE, "thread_name": "Map"}).to_string();
    fs::write(dir.path().join("session_index.jsonl"), named).unwrap();
    assert_eq!(talks(&homes, None)[0].title, "Map");
}

#[test]
fn the_last_words_are_a_question_and_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut rows = vec![user("/a", "first"), agent("one"), user("/a", "second"), agent("two")];
    let steps = json!({"type": "user", "cwd": "/a", "message": {"content": [
        {"type": "tool_result", "content": "x".repeat(300 * 1024)}]}});
    rows.extend([steps, agent("three\n\n- a"), json!({"type": "last-prompt", "lastPrompt": "x"})]);
    let file = claude(dir.path(), "/a", ONE, &rows, 1);
    let mine = |text: &str| Said { mine: true, text: text.into() };
    let theirs = |text: &str| Said { mine: false, text: text.into() };
    assert_eq!(last_words(Agent::Claude, &file).unwrap(), [mine("second"), theirs("three\n\n- a")]);
    rows.push(user("/a", "third"));
    write(&file, &rows, 1);
    assert_eq!(last_words(Agent::Claude, &file).unwrap(), [mine("third")]);
    assert!(last_words(Agent::Claude, &file.join("gone")).is_err());
}

#[test]
fn what_was_said_is_found_and_what_a_tool_wrote_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let rows = [
        user("/a", "Why does the login REDIRECT to the wrong page?"),
        json!({"type": "user", "cwd": "/a", "message": {"content": [
            {"type": "tool_result", "content": "grep: secret handshake"}]}}),
        agent("Because of the cookie\u{2019}s path: it is /app, and the größe is off."),
        agent(&format!("{}the very end", "word ".repeat(2000))),
    ];
    claude(dir.path(), "/a", ONE, &rows, 1);
    let log = logs(&[home(Agent::Claude, None, dir.path())], None).pop().unwrap();
    let find = |text: &str| mentions(&log, &Needle::new(text).unwrap());
    assert_eq!(
        find("login redirect").as_deref(),
        Some("Why does the login REDIRECT to the wrong page?")
    );
    assert_eq!(find("GRÖSSE"), None);
    assert!(find("Größe").unwrap().starts_with("\u{2026}"));
    assert_eq!(find("handshake"), None);
    assert_eq!(
        find("the very end").as_deref(),
        Some("\u{2026}word word word word word the very end")
    );
    assert!(Needle::new(" ab ").is_none(), "too short");
    assert!(Needle::new("\u{fc}\u{fc}\u{fc}").is_none(), "nothing for the first look");
}

#[test]
fn nothing_is_read_twice_that_did_not_change() {
    let dir = tempfile::tempdir().unwrap();
    let homes = [home(Agent::Claude, None, dir.path())];
    claude(dir.path(), "/a", ONE, &[user("/a", "one two")], 100);
    let mut known = Known::default();
    let log = logs(&homes, None).pop().unwrap();
    assert_eq!(known.get(&log), None);
    known.put(log.clone(), read(&log));
    assert_eq!(known.get(&log).unwrap().unwrap().title, "one two");
    claude(dir.path(), "/a", ONE, &[user("/a", "three four five")], 50);
    assert_eq!(known.get(&logs(&homes, None).pop().unwrap()), None);
}
