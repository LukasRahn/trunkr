//! Electron's `agent-session.test.ts` and `resume-session.test.ts` at 1d9af70f, ported. The
//! transcript check runs against real folders: every "not found" case is one way a
//! `claude --resume <sid>` would print "No conversation found" instead of continuing.

use super::*;
use serde_json::json;
use std::fs::File;
use std::path::PathBuf;

const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
const OTHER: &str = "0f6c1e3a-1111-4222-8333-944455556666";

fn status(status: Status, key: Option<Key>, sid: Option<&str>) -> PulseInfo {
    PulseInfo { status, key, sid: sid.map(str::to_owned), ..PulseInfo::default() }
}

fn working(sid: Option<&str>) -> PulseInfo {
    status(Status::Working, Some(Key::Thinking), sid)
}

// --- nextAgentSession: which session a pane remembers ---

/// Codex or OpenCode in the pane now (#283): the Claude session it remembered left.
#[test]
fn another_agent_in_the_pane_forgets_the_claude_session() {
    for agent in [Agent::Codex, Agent::OpenCode] {
        let other = PulseInfo { agent, ..working(None) };
        assert_eq!(next_agent_session(Some(SID), Some(&other), false), None, "{agent:?}");
    }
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
        assert_eq!(next_agent_session(None, Some(&line), false).as_deref(), Some(SID), "{line:?}");
    }
}

#[test]
fn a_new_session_in_the_same_pane_replaces_the_old_one() {
    assert_eq!(
        next_agent_session(Some(SID), Some(&working(Some(OTHER))), false).as_deref(),
        Some(OTHER)
    );
}

#[test]
fn a_line_without_a_sid_keeps_what_was_there() {
    assert_eq!(next_agent_session(Some(SID), Some(&working(None)), false).as_deref(), Some(SID));
    assert_eq!(next_agent_session(None, Some(&working(None)), false), None);
}

#[test]
fn session_end_forgets_it_with_or_without_a_sid() {
    let end = status(Status::Idle, Some(Key::Idle), None);
    assert_eq!(next_agent_session(Some(SID), Some(&end), false), None);
    let end_with = status(Status::Idle, Some(Key::Idle), Some(SID));
    assert_eq!(next_agent_session(Some(SID), Some(&end_with), false), None);
}

#[test]
fn the_shell_exit_and_a_restart_forget_it() {
    assert_eq!(
        next_agent_session(Some(SID), Some(&status(Status::Exited, None, None)), false),
        None
    );
    // Even an exit that somehow carries a sid: the shell is gone, so is the agent.
    assert_eq!(
        next_agent_session(Some(SID), Some(&status(Status::Exited, None, Some(SID))), false),
        None
    );
    assert_eq!(next_agent_session(Some(SID), None, false), None);
}

#[test]
fn an_ssh_pane_never_remembers_one() {
    assert_eq!(next_agent_session(None, Some(&working(Some(SID))), true), None);
    assert_eq!(next_agent_session(Some(SID), Some(&working(Some(SID))), true), None);
}

#[test]
fn the_sid_shape_is_checked_again_here() {
    assert_eq!(
        next_agent_session(Some(SID), Some(&working(Some("a;rm -rf ~"))), false).as_deref(),
        Some(SID)
    );
    assert_eq!(next_agent_session(None, Some(&working(Some("-r"))), false), None);
}

// --- resumeStartLines: what a restored pane types ---

fn lines(l: &[&str]) -> Vec<String> {
    l.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn no_start_lines_type_exactly_claude_resume() {
    assert_eq!(resume_start_lines(&[], SID), Some(vec![format!("claude --resume {SID}")]));
}

#[test]
fn a_last_line_that_starts_claude_gets_the_resume_appended_and_only_that_line() {
    let cases = [
        (vec!["claude"], vec![format!("claude --resume {SID}")]),
        (vec!["claude --model opus"], vec![format!("claude --model opus --resume {SID}")]),
        (
            vec!["cd apps/web", "claude --permission-mode plan"],
            vec!["cd apps/web".to_owned(), format!("claude --permission-mode plan --resume {SID}")],
        ),
        (
            vec!["claude --model=claude-opus-4-8"],
            vec![format!("claude --model=claude-opus-4-8 --resume {SID}")],
        ),
    ];
    for (given, want) in cases {
        assert_eq!(resume_start_lines(&lines(&given), SID), Some(want), "{given:?}");
    }
}

#[test]
fn a_line_that_already_picks_a_session_is_left_alone() {
    let picked = [
        "claude --resume".to_owned(),
        "claude -r".into(),
        format!("claude --resume {OTHER}"),
        "claude --continue".into(),
        "claude -c".into(),
        "claude -p hi".into(),
        "claude --print".into(),
        format!("claude --resume={OTHER}"),
        format!("claude --session-id {OTHER}"),
        "claude --fork-session".into(),
        "claude --model opus -c".into(),
        // Beyond Electron: after `--` the resume would be prompt text.
        "claude --".into(),
        "claude --model opus -- hi".into(),
    ];
    for line in picked {
        assert_eq!(resume_start_lines(std::slice::from_ref(&line), SID), None, "{line}");
    }
}

#[test]
fn anything_else_is_left_alone() {
    let others: [&[&str]; 12] = [
        &["npm run dev"],
        &["claude", "npm run dev"],
        &["claude \"fix the bug\""],
        &["claude fix"],
        &["claude.cmd"],
        &["Claude"],
        &["codex"],
        &["claude --model opus && npm test"],
        &["claude; echo hi"],
        &["claude --model opus | tee log"],
        &["claude --model $MODEL"],
        &["claude --append-system-prompt \"be brief\""],
    ];
    for given in others {
        assert_eq!(resume_start_lines(&lines(given), SID), None, "{given:?}");
    }
}

#[test]
fn white_space_is_javascripts() {
    // A tab separates words; U+0085 (NEL) does not in JavaScript, so `claude<NEL>--x` is one word.
    let tab = "claude\t--model\topus".to_owned();
    assert!(resume_start_lines(&[tab], SID).is_some());
    let nel = format!("claude{}--model", '\u{85}');
    assert_eq!(resume_start_lines(&[nel], SID), None);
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
    for sid in &hostile {
        assert_eq!(resume_start_lines(&[], sid), None, "{sid:?}");
        assert_eq!(resume_start_lines(&lines(&["claude"]), sid), None, "{sid:?}");
    }
}

// --- withAgentSessions: the session snapshot only ---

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
        "pane-1" => Some(SID.into()),
        "pane-3" => Some(OTHER.into()),
        _ => None,
    });
    assert_eq!(sessions_in(&out), [Some(SID.into()), None, Some(OTHER.into())]);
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
    assert_eq!(sessions_in(&with_agent_sessions(&ssh, &|_| Some(SID.into()))), [None]);
}

#[test]
fn an_invalid_answer_is_dropped_and_an_old_value_removed() {
    let tree =
        split(vec![leaf("pane-1", json!({"agentSession": OTHER})), leaf("pane-2", json!({}))]);
    let out = with_agent_sessions(&tree, &|_| Some("a;b".into()));
    assert_eq!(sessions_in(&out), [None, None]);
    assert!(out["children"][0].get("agentSession").is_none());
}

#[test]
fn the_snapshots_remembered_sessions() {
    let tree = split(vec![
        leaf("a", json!({"agentSession": SID})),
        leaf("b", json!({})),
        leaf("s", json!({"agentSession": SID, "ssh": {"kind": "profile", "id": "p"}})),
        leaf("m", json!({"agentSession": "-rf"})),
        leaf("n", json!({"agentSession": "a b"})),
    ]);
    assert_eq!(remembered_sessions(&tree), [("a".to_owned(), SID.to_owned())]);
    let single = leaf("c", json!({"agentSession": OTHER}));
    assert_eq!(remembered_sessions(&single), [("c".to_owned(), OTHER.to_owned())]);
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
    manifold: PathBuf,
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
            manifold: p.join("manifold-home"),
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
            manifold_home: &self.manifold,
            system_dir: &self.system,
            home: &self.home,
            now,
        }
    }

    fn account_root(&self, id: &str) -> PathBuf {
        self.manifold.join("claude-profiles").join(id)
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
