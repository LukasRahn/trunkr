//! The transcript check runs against real folders: every "not found" case is one way a `claude
//! --resume <sid>` would print "No conversation found" instead of continuing.

use super::*;
use serde_json::json;
use std::fs::File;
use std::path::PathBuf;
use trunkr_core::agents::find;

const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
const OTHER: &str = "0f6c1e3a-1111-4222-8333-944455556666";

fn status(status: Status, key: Option<Key>, sid: Option<&str>) -> PulseInfo {
    PulseInfo { status, key, sid: sid.map(str::to_owned), ..PulseInfo::default() }
}

fn working(sid: Option<&str>) -> PulseInfo {
    status(Status::Working, Some(Key::Thinking), sid)
}

fn thread(agent: Agent, id: &str) -> Thread {
    Thread { agent, id: id.to_owned() }
}

fn claude(id: &str) -> Thread {
    thread(Agent::Claude, id)
}

/// What a pane that remembers Claude's SID does after `info`.
fn after(info: &PulseInfo) -> Option<Thread> {
    next_agent_session(Some(&claude(SID)), Some(info), false)
}

// --- Which conversation a pane remembers ---

/// Another agent in the pane now (#283): the conversation it remembered left.
#[test]
fn another_agent_in_the_pane_forgets_the_conversation() {
    for agent in [Agent::Codex, Agent::OpenCode, Agent::Program] {
        let other = PulseInfo { agent, ..working(None) };
        assert_eq!(after(&other), None, "{agent:?}");
        let theirs = thread(agent, OTHER);
        let kept = next_agent_session(Some(&theirs), Some(&other), false);
        assert_eq!(kept, Some(theirs), "its own stays");
    }
    let opencode = PulseInfo { agent: Agent::OpenCode, ..working(Some("ses_4f2aB")) };
    assert_eq!(after(&opencode), Some(thread(Agent::OpenCode, "ses_4f2aB")));
}

/// A program's report names nobody: it may be Codex's own.
#[test]
fn a_nameless_report_keeps_codexs_conversation_until_it_clears() {
    let codex = thread(Agent::Codex, OTHER);
    let next = |state, key| {
        let info = PulseInfo { agent: Agent::Program, ..status(state, key, None) };
        next_agent_session(Some(&codex), Some(&info), false)
    };
    assert_eq!(next(Status::Working, Some(Key::Tool)), Some(codex.clone()));
    assert_eq!(next(Status::Exited, None), Some(codex.clone()), "a failed turn's error");
    assert_eq!(next(Status::Idle, Some(Key::Idle)), None);
}

#[test]
fn a_line_with_a_valid_sid_is_a_live_session_whatever_its_key() {
    let lines = [
        working(Some(SID)),
        status(Status::Idle, Some(Key::Ready), Some(SID)),
        status(Status::Done, Some(Key::Done), Some(SID)),
        status(Status::Waiting, Some(Key::Input), Some(SID)),
    ];
    for line in lines {
        assert_eq!(next_agent_session(None, Some(&line), false), Some(claude(SID)), "{line:?}");
    }
    assert_eq!(after(&working(Some(OTHER))), Some(claude(OTHER)), "a new one takes its place");
}

#[test]
fn a_line_without_a_sid_keeps_what_was_there() {
    assert_eq!(after(&working(None)), Some(claude(SID)));
    assert_eq!(next_agent_session(None, Some(&working(None)), false), None);
}

/// WHEN an agent says that its session is over THEN that conversation is; WHEN it is only gone, its
/// shell ended or another agent speaks THEN it is not.
#[test]
fn only_the_agents_own_word_ends_a_conversation() {
    let codex = thread(Agent::Codex, OTHER);
    let idle = |agent, sid| PulseInfo { agent, ..status(Status::Idle, Some(Key::Idle), sid) };
    assert!(says_over(&idle(Agent::Claude, Some(SID)), &claude(SID)), "/exit, /clear");
    assert!(says_over(&idle(Agent::Claude, None), &claude(SID)));
    assert!(says_over(&idle(Agent::Program, None), &codex), "`clear`, which names nobody");
    assert!(says_over(&idle(Agent::Program, None), &claude(SID)), "Claude Code says it too");
    assert!(!says_over(&idle(Agent::Claude, Some(OTHER)), &claude(SID)), "one inside it");
    assert!(!says_over(&idle(Agent::OpenCode, None), &claude(SID)), "another agent's");
    for thread in [claude(SID), codex] {
        assert!(!says_over(&crate::program::gone(), &thread), "seen to be gone: {thread:?}");
        assert!(!says_over(&status(Status::Exited, None, None), &thread), "its shell ended");
        assert!(!says_over(&status(Status::Idle, Some(Key::Ready), None), &thread), "at rest");
    }
}

#[test]
fn session_end_and_the_shells_exit_leave_it() {
    for sid in [None, Some(SID)] {
        assert_eq!(after(&status(Status::Idle, Some(Key::Idle), sid)), None);
        // Even an exit that somehow carries a sid: the shell is gone, so is the agent.
        assert_eq!(after(&status(Status::Exited, None, sid)), None);
    }
    assert_eq!(next_agent_session(Some(&claude(SID)), None, false), None);
}

#[test]
fn an_ssh_pane_never_remembers_one() {
    assert_eq!(next_agent_session(None, Some(&working(Some(SID))), true), None);
    assert_eq!(next_agent_session(Some(&claude(SID)), Some(&working(Some(SID))), true), None);
}

#[test]
fn the_sid_shape_is_checked_again_here() {
    assert_eq!(after(&working(Some("a;rm -rf ~"))), Some(claude(SID)));
    assert_eq!(next_agent_session(None, Some(&working(Some("-r"))), false), None);
    assert_eq!(Thread::recorded("codex", SID), Some(thread(Agent::Codex, SID)));
    assert_eq!(Thread::recorded("codex", "a b"), None);
    assert_eq!(Thread::recorded("gemini", SID), None, "no agent whose status we read");
}

// --- What a restored pane types ---

/// `lines` with agent `id`'s conversation `sid`.
fn resume(id: &str, lines: &[&str], sid: &str) -> Option<Vec<String>> {
    let lines: Vec<String> = lines.iter().map(|s| (*s).to_owned()).collect();
    resume_lines(find(id).unwrap(), &lines, sid, Say::Nothing)
}

#[test]
fn a_moved_pane_goes_on_whatever_its_own_line_is() {
    let moved = |id: &str, line: &str, say| {
        let lines = move_lines(find(id).unwrap(), &[line.to_owned()], SID, say).unwrap();
        lines.join("\n")
    };
    let go = |id: &str, line: &str| moved(id, line, Say::Continue);
    let said = "\"Continue where you left off.\"";
    let opus = "claude --model opus";
    assert_eq!(moved("claude", opus, Say::Nothing), format!("{opus} --resume {SID}"));
    assert_eq!(go("claude", "claude"), format!("claude --resume {SID} {said}"));
    assert_eq!(go("codex", "codex -m gpt-5"), format!("codex -m gpt-5 resume {SID} {said}"));
    assert_eq!(go("opencode", "opencode"), format!("opencode --session {SID} --prompt {said}"));
    // What the pane starts beside the agent does not run again.
    assert_eq!(go("claude", "npm run dev"), format!("claude --resume {SID} {said}"));
    assert_eq!(moved("codex", "codex \"fix it\"", Say::Nothing), format!("codex resume {SID}"));
    assert_eq!(move_lines(find("claude").unwrap(), &[], "-r", Say::Continue), None);
}

#[test]
fn no_start_lines_type_exactly_the_agents_resume() {
    for (id, line) in [
        ("claude", format!("claude --resume {SID}")),
        ("codex", format!("codex resume {SID}")),
        ("opencode", format!("opencode --session {SID}")),
    ] {
        assert_eq!(resume(id, &[], SID), Some(vec![line]));
    }
    assert_eq!(resume("gemini", &[], SID), None, "its conversations are never known");
}

#[test]
fn a_last_line_that_starts_the_agent_gets_the_resume_appended_and_only_that_line() {
    let cases = [
        ("claude", "claude --model opus", "--resume"),
        ("claude", "claude --permission-mode plan", "--resume"),
        ("claude", "claude --model=claude-opus-4-8", "--resume"),
        ("claude", "claude --add-dir ../a ../b --verbose --allowedTools Bash Edit", "--resume"),
        ("claude", "claude --a-new-flag value --worktree", "--resume"),
        ("codex", "codex", "resume"),
        ("codex", "codex --approve-for-me", "resume"),
        ("codex", "codex -m gpt-5 -c model_reasoning_effort=high --search", "resume"),
        ("codex", "codex --model=gpt-5 --cd ../web", "resume"),
        ("opencode", "opencode --auto", "--session"),
        ("opencode", "opencode -m anthropic/claude-opus-4-8 --agent build", "--session"),
    ];
    for (id, line, word) in cases {
        let want = vec!["cd apps/web".to_owned(), format!("{line} {word} {SID}")];
        assert_eq!(resume(id, &["cd apps/web", line], SID), Some(want), "{line}");
    }
}

#[test]
fn a_line_that_already_picks_a_conversation_is_left_alone() {
    let picked = [
        "claude --resume",
        "claude -r",
        "claude --resume 0f6c1e3a-1111-4222-8333-944455556666",
        "claude --continue",
        "claude -c",
        "claude -p hi",
        "claude --print",
        "claude --resume=0f6c1e3a-1111-4222-8333-944455556666",
        "claude --session-id 0f6c1e3a-1111-4222-8333-944455556666",
        "claude --fork-session",
        "claude --model opus -c",
        // After `--` the resume would be prompt text.
        "claude --",
        "claude --model opus -- hi",
        "codex resume 0f6c1e3a-1111-4222-8333-944455556666",
        "codex resume --last",
        "codex --yolo fork",
        "codex exec",
        "codex -- hi",
        // It would take `resume` for a second picture.
        "codex -i shot.png",
        "opencode -s ses_1",
        "opencode --session=ses_1",
        "opencode -c",
        "opencode --continue --fork",
        "opencode --prompt hi",
        "opencode run",
    ];
    for line in picked {
        let id = line.split(' ').next().unwrap();
        assert_eq!(resume(id, &[line], SID), None, "{line}");
    }
}

#[test]
fn anything_else_is_left_alone() {
    let others: [(&str, &[&str]); 23] = [
        // A first message: resumed, the conversation would get it again.
        ("claude", &["claude --model opus /init"]),
        ("claude", &["claude --model=opus /init"]),
        ("claude", &["claude --dangerously-skip-permissions /init"]),
        ("claude", &["claude --add-dir ../a --verbose /init"]),
        ("claude", &["npm run dev"]),
        ("claude", &["claude", "npm run dev"]),
        ("claude", &["claude \"fix the bug\""]),
        ("claude", &["claude fix"]),
        ("claude", &["claude.cmd"]),
        ("claude", &["Claude"]),
        ("claude", &["codex"]),
        ("claude", &["claude --model opus && npm test"]),
        ("claude", &["claude; echo hi"]),
        ("claude", &["claude --model opus | tee log"]),
        ("claude", &["claude --model $MODEL"]),
        ("claude", &["claude --append-system-prompt \"be brief\""]),
        ("codex", &["claude"]),
        ("codex", &["codex --yolo fix"]),
        ("codex", &["codex -m"]),
        // A flag this app does not know may take the next word, or not.
        ("codex", &["codex --new-flag value"]),
        ("codex", &["codex && npm test"]),
        ("opencode", &["opencode ./web"]),
        ("opencode", &["opencode -m $MODEL"]),
    ];
    for (id, given) in others {
        assert_eq!(resume(id, given, SID), None, "{given:?}");
    }
}

#[test]
fn white_space_is_javascripts() {
    // A tab separates words; U+0085 (NEL) does not in JavaScript, so `claude<NEL>--x` is one word.
    assert!(resume("claude", &["claude\t--model\topus"], SID).is_some());
    let nel = format!("claude{}--model", '\u{85}');
    assert_eq!(resume("claude", &[&nel], SID), None);
}

#[test]
fn a_sid_a_shell_could_act_on_never_reaches_the_line() {
    let hostile = [
        format!("{SID};rm -rf ~"),
        format!("{SID} --dangerously-skip-permissions"),
        "a&b".into(),
        "a|b".into(),
        "a`b`".into(),
        "a$(b)".into(),
        "a\nb".into(),
        "a\rb".into(),
        "-r".into(),
        "--continue".into(),
        String::new(),
        "a".repeat(65),
        "a/b".into(),
        "../x".into(),
        "a b".into(),
    ];
    for (id, sid) in
        ["claude", "codex", "opencode"].iter().flat_map(|i| hostile.iter().map(move |s| (i, s)))
    {
        assert_eq!(resume(id, &[], sid), None, "{sid:?}");
        assert_eq!(resume(id, &[id], sid), None, "{sid:?}");
    }
}

// --- The session snapshot, the only tree that carries them ---

fn leaf(id: &str, extra: Value) -> Value {
    let mut leaf = json!({"type": "leaf", "id": id, "cwd": "/w"});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        leaf[k] = v;
    }
    leaf
}

fn split(children: Vec<Value>) -> Value {
    let n = children.len() as f64;
    let sizes: Vec<f64> = children.iter().map(|_| 1.0 / n).collect();
    json!({"type": "split", "id": "split-1", "direction": "row", "children": children, "sizes": sizes})
}

fn sessions_in(t: &Value) -> Vec<Option<String>> {
    match t["type"].as_str() {
        Some("split") => t["children"].as_array().unwrap().iter().flat_map(sessions_in).collect(),
        _ => vec![t.get("agentSession").and_then(Value::as_str).map(str::to_owned)],
    }
}

#[test]
fn each_local_leaf_records_its_session_from_the_lookup_by_leaf_id() {
    let tree = split(vec![
        leaf("pane-1", json!({})),
        leaf("pane-2", json!({})),
        leaf("pane-3", json!({})),
    ]);
    let out = with_agent_sessions(&tree, &|id| match id {
        "pane-1" => Some(claude(SID)),
        "pane-2" => Some(thread(Agent::Codex, OTHER)),
        "pane-3" => Some(claude(OTHER)),
        _ => None,
    });
    assert_eq!(sessions_in(&out), [Some(SID.into()), None, Some(OTHER.into())]);
    // Under a key of its own: an older version would type `claude --resume` with it.
    assert_eq!(out["children"][1]["agentThread"], json!({"agent": "codex", "id": OTHER}));
    assert_eq!(sessions_in(&tree), [None, None, None], "the input tree is not edited");
    // The session goes last, after every field the leaf had: `{ ...leaf, agentSession }`.
    let first = &out["children"][0];
    assert_eq!(
        first.as_object().unwrap().keys().next_back().map(String::as_str),
        Some("agentSession")
    );
}

#[test]
fn an_ssh_leaf_carries_none_even_when_the_lookup_answers_one() {
    let ssh = leaf("pane-1", json!({"ssh": {"kind": "config-host", "host": "box"}}));
    assert_eq!(sessions_in(&with_agent_sessions(&ssh, &|_| Some(claude(SID)))), [None]);
}

#[test]
fn an_invalid_answer_is_dropped_and_an_old_value_removed() {
    let both = json!({"agentSession": OTHER, "agentThread": {"agent": "codex", "id": OTHER}});
    for agent in [Agent::Claude, Agent::OpenCode] {
        let out =
            with_agent_sessions(&leaf("pane-1", both.clone()), &|_| Some(thread(agent, "a;b")));
        assert_eq!(out, leaf("pane-1", json!({})), "{agent:?}");
    }
}

#[test]
fn absent_means_on_only_an_explicit_false_turns_it_off() {
    assert!(resume_sessions_on(None));
    assert!(resume_sessions_on(Some(&json!({}))));
    assert!(resume_sessions_on(Some(&json!({"resumeAgentSessions": true}))));
    assert!(!resume_sessions_on(Some(&json!({"resumeAgentSessions": false}))));
}

// --- sessionTranscriptExists ---

struct Machine {
    _tmp: tempfile::TempDir,
    system: PathBuf,
    trunkr: PathBuf,
    project: PathBuf,
    other: PathBuf,
    home: PathBuf,
    accounts: Vec<Value>,
}

impl Machine {
    fn new() -> Machine {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path();
        let m = Machine {
            system: p.join("dot-claude"),
            trunkr: p.join("trunkr-home"),
            project: p.join("work").join("my-project"),
            other: p.join("work").join("other"),
            home: p.join("home"),
            accounts: vec![
                json!({"id": "acc-login-1", "name": "Work", "kind": "login"}),
                json!({"id": "acc-key-1", "name": "Key", "kind": "api-key", "apiKeyEnc": "x"}),
            ],
            _tmp: tmp,
        };
        for d in [&m.system, &m.project, &m.other, &m.home] {
            fs::create_dir_all(d).unwrap();
        }
        m
    }

    fn check(&self) -> TranscriptCheck<'_> {
        self.check_at(SystemTime::now())
    }

    fn check_at(&self, now: SystemTime) -> TranscriptCheck<'_> {
        TranscriptCheck {
            accounts: &self.accounts,
            trunkr_home: &self.trunkr,
            system_dir: &self.system,
            home: &self.home,
            now,
        }
    }

    fn account_root(&self, id: &str) -> PathBuf {
        self.trunkr.join("claude-profiles").join(id)
    }

    /// `<root>/projects/<mangled cwd>/<name>` on disk.
    fn transcript(&self, root: &Path, cwd: &Path, name: &str) -> PathBuf {
        let dir = root.join("projects").join(mangle_project_dir(&cwd.to_string_lossy()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        fs::write(&file, "{\"type\":\"user\"}\n").unwrap();
        file
    }

    fn exists(&self, sid: &str, account: Option<&str>, cwd: &Path) -> bool {
        session_transcript_exists(sid, account, &cwd.to_string_lossy(), &self.check())
    }
}

fn own() -> String {
    format!("{SID}.jsonl")
}

#[test]
fn a_system_pane_finds_its_transcript_in_the_system_profile_under_its_folder() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    assert!(m.exists(SID, None, &m.project));
}

#[test]
fn a_login_pane_finds_it_in_that_accounts_profile() {
    let m = Machine::new();
    m.transcript(&m.account_root("acc-login-1"), &m.project, &own());
    assert!(m.exists(SID, Some("acc-login-1"), &m.project));
}

#[test]
fn an_api_key_account_reads_the_system_profile_as_its_claude_does() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    assert!(m.exists(SID, Some("acc-key-1"), &m.project));
}

#[test]
fn a_folder_that_is_gone_starts_at_home_so_the_session_is_looked_for_there() {
    let m = Machine::new();
    let gone = m.project.parent().unwrap().join("gone");
    m.transcript(&m.system, &m.home, &own());
    assert!(m.exists(SID, None, &gone));
    // …and NOT under the vanished folder's own name, where claude would not run.
    let m2 = Machine::new();
    let gone2 = m2.project.parent().unwrap().join("gone");
    m2.transcript(&m2.system, &gone2, &own());
    assert!(!m2.exists(SID, None, &gone2));
}

#[test]
fn no_transcript_at_all_is_not_found() {
    let m = Machine::new();
    assert!(!m.exists(SID, None, &m.project));
}

#[test]
fn a_transcript_under_another_project_folder_is_not_found() {
    let m = Machine::new();
    m.transcript(&m.system, &m.other, &own());
    assert!(!m.exists(SID, None, &m.project));
}

#[test]
fn a_transcript_under_another_profile_than_the_panes_is_not_found() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    assert!(!m.exists(SID, Some("acc-login-1"), &m.project), "login pane, System transcript");
    fs::remove_dir_all(m.system.join("projects")).unwrap();
    m.transcript(&m.account_root("acc-login-1"), &m.project, &own());
    assert!(!m.exists(SID, None, &m.project), "System pane, account transcript");
    assert!(!m.exists(SID, Some("acc-key-1"), &m.project), "API-key pane, account transcript");
}

#[test]
fn a_transcript_claude_codes_cleanup_is_about_to_delete_is_not_found() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    let day = Duration::from_secs(24 * 60 * 60);
    let cwd = m.project.to_string_lossy().into_owned();
    let at = |days: u32| {
        session_transcript_exists(SID, None, &cwd, &m.check_at(SystemTime::now() + day * days))
    };
    assert!(at(28), "28 days");
    assert!(!at(31), "31 days");
    assert!(MAX_TRANSCRIPT_AGE < day * 30, "under Claude Code's default cleanupPeriodDays");
    // A file from the future (a clock that moved) is young.
    let future = m.check_at(SystemTime::now() - day);
    assert!(session_transcript_exists(SID, None, &cwd, &future));
}

#[test]
fn another_sessions_transcript_or_a_folder_of_that_name_is_not_found() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &format!("{OTHER}.jsonl"));
    assert!(!m.exists(SID, None, &m.project));
    let dir = m.system.join("projects").join(mangle_project_dir(&m.project.to_string_lossy()));
    fs::create_dir_all(dir.join(own())).unwrap();
    assert!(!m.exists(SID, None, &m.project));
}

#[cfg(unix)]
#[test]
fn a_link_named_like_the_transcript_is_not_one_claude_code_wrote() {
    let m = Machine::new();
    let real = m.transcript(&m.system, &m.other, "elsewhere.jsonl");
    let dir = m.system.join("projects").join(mangle_project_dir(&m.project.to_string_lossy()));
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(real, dir.join(own())).unwrap();
    assert!(!m.exists(SID, None, &m.project));
}

#[test]
fn a_sid_a_shell_or_a_path_could_act_on_is_refused_even_with_a_file_of_that_name() {
    let m = Machine::new();
    // Legal file names on every platform: without the shape check here, the name comparison
    // alone would find them.
    for bad in ["a;b", "a b", "-r", "a&b"] {
        m.transcript(&m.system, &m.project, &format!("{bad}.jsonl"));
        assert!(!m.exists(bad, None, &m.project), "{bad:?}");
    }
    for bad in ["../x", "a/b", "..", "", &"a".repeat(65)] {
        assert!(!m.exists(bad, None, &m.project), "{bad:?}");
    }
}

#[test]
fn a_traversal_shaped_sid_cannot_reach_a_file_outside_the_project_folder() {
    let m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    fs::write(m.system.join("projects").join("evil.jsonl"), "").unwrap();
    assert!(!m.exists("../evil", None, &m.project));
}

#[test]
fn a_malformed_unknown_or_traversal_account_id_is_not_found_never_the_system_profile() {
    let mut m = Machine::new();
    m.transcript(&m.system, &m.project, &own());
    m.transcript(&m.account_root("acc-login-1"), &m.project, &own());
    m.accounts.push(json!({"id": "../..", "name": "x", "kind": "login"}));
    m.accounts.push(json!({"id": "a/b", "name": "y", "kind": "login"}));
    for bad in ["../..", "a/b", "", "acc-unknown"] {
        assert!(!m.exists(SID, Some(bad), &m.project), "{bad:?}");
    }
    // Negative control: the real accounts are found.
    assert!(m.exists(SID, Some("acc-login-1"), &m.project));
}

#[test]
fn an_empty_cwd_is_not_found() {
    let m = Machine::new();
    m.transcript(&m.system, &m.home, &own());
    assert!(!session_transcript_exists(SID, None, "", &m.check()));
}

#[test]
fn the_age_is_read_from_the_file_itself() {
    let m = Machine::new();
    let file = m.transcript(&m.system, &m.project, &own());
    let old = SystemTime::now() - Duration::from_secs(40 * 24 * 60 * 60);
    File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
    assert!(!m.exists(SID, None, &m.project));
}

// --- What the agents did when the app closed ---

/// WHEN the app is closed while an agent rests THEN the next start knows what it was, since when and
/// whether the user saw it, so that only another state, or the same one begun later, is news.
#[test]
fn a_session_records_what_each_agent_did() {
    let seen =
        LeftState { state: AgentState::Done, since: 90_000, seen: true, put: None, version: None };
    let works = LeftState {
        state: AgentState::Working,
        since: 80_000,
        seen: false,
        put: None,
        version: None,
    };
    // The user put it off.
    let works = LeftState { put: Some(Put::Later(Some(95_000))), ..works };
    let tree = json!({"type": "split", "id": "split-4", "direction": "row", "children": [
        {"type": "leaf", "id": "pane-1", "cwd": "/w"},
        {"type": "leaf", "id": "pane-2", "cwd": "/w", "agentState": {"is": "done"}},
        {"type": "leaf", "id": "pane-3", "cwd": "/w"}]});
    let tree = with_left_states(&tree, &|id| match id {
        "pane-1" => Some(seen),
        "pane-3" => Some(works),
        _ => None,
    });
    let text = tree.to_string();
    assert_eq!(text.matches("agentState").count(), 2, "an old one stayed: {text}");
    let layout = json!({"tabs": [{"tree": tree}]});
    assert_eq!(left_states(Some(&layout)), HashMap::from([(1, seen), (3, works)]));
    for broken in [json!({"is": "dancing", "since": 1}), json!({"is": "done"}), json!(7)] {
        let leaf = json!({"type": "leaf", "id": "pane-1", "agentState": broken});
        assert!(left_states(Some(&json!({"tabs": [{"tree": leaf}]}))).is_empty());
    }

    let done = Some(AgentState::Done);
    assert!(seen.is_still(done, Some(90_400)) && seen.is_still(done, None));
    assert!(!seen.is_still(done, Some(3_600_000)), "a turn that ended meanwhile is news");
    assert!(!seen.is_still(Some(AgentState::NeedsYou), None) && !seen.is_still(None, None));
    assert!(!works.is_still(done, Some(80_000)));
}
