use super::*;

const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
const OTHER: &str = "0f6c1e3a-1111-4222-8333-944455556666";

/// Two accounts of one agent and a folder the user works in.
struct Two {
    tmp: tempfile::TempDir,
    work: PathBuf,
    project: String,
}

impl Two {
    fn new() -> Two {
        let tmp = tempfile::tempdir().unwrap();
        // As Claude Code names it, whatever the temp folder's own path has in it.
        let work = tmp.path().join("work").join("my shop");
        fs::create_dir_all(&work).unwrap();
        let project = mangle_project_dir(work.to_str().unwrap());
        for side in ["a", "b"] {
            fs::create_dir(tmp.path().join(side)).unwrap();
        }
        Two { tmp, work, project }
    }

    fn side(&self, name: &str) -> Side {
        let folder = self.tmp.path().join(name);
        Side { claude_config: folder.join(".claude.json"), folder }
    }

    fn write(&self, at: &str, text: &str) -> PathBuf {
        let file = self.tmp.path().join(at);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    }

    fn read(&self, at: &str) -> Option<String> {
        fs::read_to_string(self.tmp.path().join(at)).ok()
    }

    fn plan(&self, agent: Agent, from: &str, to: &str) -> Result<Move, Refused> {
        let thread = Thread::new(agent, SID).unwrap();
        Move::plan(&thread, self.side(from), self.side(to), &[])
    }

    fn carry(&self, agent: Agent, from: &str, to: &str) {
        self.plan(agent, from, to).unwrap().copy().unwrap();
    }

    /// A transcript's first rows; the folder is in none of the very first.
    fn transcript(&self) -> String {
        let cwd = json!(self.work.to_str().unwrap());
        format!("{{\"type\":\"queue-operation\"}}\n{{\"type\":\"user\",\"cwd\":{cwd}}}\n")
    }

    /// Everything below `side`, by its path there.
    fn all(&self, side: &str) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for (name, meta) in entries(dir) {
                let path = dir.join(name);
                match meta.is_dir() {
                    true => walk(root, &path, out),
                    false => out.push(
                        path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/"),
                    ),
                }
            }
        }
        let root = self.tmp.path().join(side);
        let mut out = Vec::new();
        walk(&root, &root, &mut out);
        out.sort();
        out
    }
}

fn older(file: &Path) {
    let old = SystemTime::now() - Duration::from_secs(3600);
    File::options().write(true).open(file).unwrap().set_modified(old).unwrap();
}

#[test]
fn claudes_conversation_goes_along_and_nothing_else_does() {
    let two = Two::new();
    let (log, project) = (two.transcript(), &two.project);
    let own = [
        format!("projects/{project}/{SID}.jsonl"),
        format!("projects/{project}/{SID}/subagents/agent-a1.jsonl"),
        format!("projects/{project}/{SID}/subagents/agent-a1.meta.json"),
        format!("projects/{project}/{SID}/tool-results/r1.txt"),
        format!("file-history/{SID}/77af@v1"),
        format!("tasks/{SID}/1.json"),
        format!("todos/{SID}-agent-{SID}.json"),
    ];
    for file in &own {
        two.write(&format!("a/{file}"), if file == &own[0] { &log } else { file });
    }
    older(&two.tmp.path().join(format!("a/{}", own[0])));
    // The login, the settings, the memory and other conversations are the account's.
    for file in [
        ".credentials.json".to_owned(),
        ".claude.json".to_owned(),
        "settings.json".to_owned(),
        "CLAUDE.md".to_owned(),
        "history.jsonl".to_owned(),
        "plugins/installed_plugins.json".to_owned(),
        format!("projects/{project}/{OTHER}.jsonl"),
        format!("projects/{project}/memory/MEMORY.md"),
        format!("file-history/{OTHER}/1@v1"),
        format!("todos/{OTHER}-agent-{OTHER}.json"),
    ] {
        two.write(&format!("a/{file}"), "{}");
    }

    let plan = two.plan(Agent::Claude, "a", "b").unwrap();
    assert_eq!(plan.folder.as_deref(), Some(&*two.work), "off its rows");
    assert_eq!(two.all("b"), Vec::<String>::new(), "a plan writes nothing");
    plan.copy().unwrap();
    let mut want = own.to_vec();
    want.sort();
    assert_eq!(two.all("b"), want);
    assert_eq!(two.read(&format!("b/{}", own[0])).unwrap(), log);
    assert_eq!(two.read(&format!("b/{}", own[1])).unwrap(), own[1]);
    // Claude Code deletes old conversations by their age, which a copy does not take back.
    let written = |side: &str| {
        let file = two.tmp.path().join(side).join(&own[0]);
        fs::metadata(file).unwrap().modified().unwrap()
    };
    assert_eq!(written("a"), written("b"));
}

/// WHEN the folder of a conversation is gone THEN it can go on in another one of the same account:
/// its files lie for that one too, and the old ones stay.
#[test]
fn a_conversation_goes_on_in_another_folder() {
    let two = Two::new();
    let own = [
        format!("projects/gone/{SID}.jsonl"),
        format!("projects/gone/{SID}/subagents/agent-a1.jsonl"),
        format!("file-history/{SID}/77af@v1"),
    ];
    for file in &own {
        two.write(&format!("a/{file}"), file);
    }
    let thread = Thread::new(Agent::Claude, SID).unwrap();
    let go = Move::into_folder(&thread, two.side("a"), &two.work);
    go.copy().unwrap();
    let project = &two.project;
    let mut want = own.to_vec();
    want.extend([
        format!("projects/{project}/{SID}.jsonl"),
        format!("projects/{project}/{SID}/subagents/agent-a1.jsonl"),
    ]);
    want.sort();
    assert_eq!(two.all("a"), want);
    // It went on there: a second time changes nothing.
    let there = format!("a/projects/{project}/{SID}.jsonl");
    let grown = format!("{} and on", own[0]);
    two.write(&there, &grown);
    go.copy().unwrap();
    assert_eq!(two.read(&there), Some(grown));
    // Codex finds one by its name, wherever it is asked.
    let codex =
        Move::into_folder(&Thread::new(Agent::Codex, SID).unwrap(), two.side("b"), &two.work);
    codex.copy().unwrap();
    assert_eq!(two.all("b"), Vec::<String>::new());
}

#[test]
fn a_conversation_that_was_there_before_is_never_lost() {
    let two = Two::new();
    let at = |side: &str| format!("{side}/projects/{}/{SID}.jsonl", two.project);
    let log = two.transcript();
    let longer = format!("{log}{{\"n\":2}}\n");
    let replaced = |side: &str| format!("{}.replaced", at(side));

    // It went on at the other account, and comes back.
    two.write(&at("a"), &log);
    two.write(&at("b"), &longer);
    two.carry(Agent::Claude, "b", "a");
    assert_eq!(two.read(&at("a")).unwrap(), longer);
    // The same, or one that went on from ours: it stays.
    let kept = two.write(&at("b"), &format!("{longer}{{\"n\":3}}\n"));
    older(&kept);
    let before = fs::metadata(&kept).unwrap().modified().unwrap();
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.read(&at("b")).unwrap(), format!("{longer}{{\"n\":3}}\n"));
    assert_eq!(fs::metadata(&kept).unwrap().modified().unwrap(), before);
    assert_eq!(two.read(&replaced("b")), None);
    // Another end: it makes room, and the last one that did is still there.
    for other in ["one\n", "two\n"] {
        two.write(&at("b"), &format!("{log}{other}"));
        two.carry(Agent::Claude, "a", "b");
        assert_eq!(two.read(&at("b")).unwrap(), longer);
        assert_eq!(two.read(&replaced("b")).unwrap(), format!("{log}{other}"));
    }

    // Beside it, what is newer stays.
    let beside = |side: &str| format!("{side}/file-history/{SID}/f@v1");
    two.write(&beside("a"), "a's");
    two.write(&beside("b"), "b's");
    older(&two.tmp.path().join(beside("a")));
    two.write(&format!("b/file-history/{SID}/only@v1"), "b's");
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.read(&beside("b")).unwrap(), "b's");
    older(&two.tmp.path().join(beside("b")));
    two.write(&beside("a"), "a's later");
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.read(&beside("b")).unwrap(), "a's later");
    assert!(two.read(&format!("b/file-history/{SID}/only@v1")).is_some());
    let tmp = |f: &String| f.ends_with(".tmp");
    assert!(!two.all("b").iter().any(tmp));
}

#[test]
fn what_cannot_go_along_says_why() {
    let two = Two::new();
    let why = |two: &Two| two.plan(Agent::Claude, "a", "b").unwrap_err().to_string();
    assert_eq!(why(&two), "The conversation was not found");
    let log = two.write(&format!("a/projects/{}/{SID}.jsonl", two.project), &two.transcript());
    assert!(two.plan(Agent::Claude, "a", "b").is_ok());
    // Started again somewhere else, Claude Code would not find it.
    fs::remove_dir(&two.work).unwrap();
    assert_eq!(why(&two), "The conversation's folder is gone");
    fs::remove_file(log).unwrap();
    assert_eq!(why(&two), "The conversation was not found");

    // A folder in the place of the file: the system says what it does not like.
    let two = Two::new();
    let at = format!("projects/{}/{SID}.jsonl", two.project);
    two.write(&format!("a/{at}"), &two.transcript());
    two.write(&format!("b/{at}.replaced/x"), "");
    two.write(&format!("b/{at}"), "another");
    let error = two.plan(Agent::Claude, "a", "b").unwrap().copy().unwrap_err().to_string();
    assert!(error.starts_with("Copying the conversation failed: "), "{error}");
    assert_eq!(two.read(&format!("b/{at}")).unwrap(), "another", "still there");
}

#[cfg(unix)]
#[test]
fn a_link_does_not_go_along() {
    let two = Two::new();
    let secret = two.write("secret", "s");
    two.write(&format!("a/projects/{}/{SID}.jsonl", two.project), &two.transcript());
    let beside = two.tmp.path().join(format!("a/projects/{}/{SID}", two.project));
    fs::create_dir(&beside).unwrap();
    std::os::unix::fs::symlink(&secret, beside.join("file")).unwrap();
    std::os::unix::fs::symlink(two.tmp.path(), beside.join("folder")).unwrap();
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.all("b"), [format!("projects/{}/{SID}.jsonl", two.project)]);
}

/// Windows: a junction needs no rights, unlike a link.
#[cfg(windows)]
#[test]
fn a_link_does_not_go_along() {
    let two = Two::new();
    two.write("elsewhere/secret", "s");
    two.write(&format!("a/projects/{}/{SID}.jsonl", two.project), &two.transcript());
    let beside = two.tmp.path().join(format!("a/projects/{}/{SID}", two.project));
    fs::create_dir(&beside).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([beside.join("folder"), two.tmp.path().join("elsewhere")].map(|p| {
            // `mklink` takes a slash for an option.
            p.to_str().unwrap().replace('/', "\\")
        }))
        .stdout(std::process::Stdio::null())
        .status();
    assert!(made.unwrap().success());
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.all("b"), [format!("projects/{}/{SID}.jsonl", two.project)]);
}

#[test]
fn a_folders_trust_is_repeated_only_where_the_user_gave_it() {
    let two = Two::new();
    two.write(&format!("a/projects/{}/{SID}.jsonl", two.project), &two.transcript());
    let key = |path: &Path| path.to_str().unwrap().replace('\\', "/");
    let (work, above) = (key(&two.work), key(two.work.parent().unwrap()));
    let beside = format!("{above}/other");
    let given = json!({"oauthAccount": {"emailAddress": "a@example.com"}, "projects": {
        &above: {TRUSTED: true, "allowedTools": ["Bash"]},
        &work: {TRUSTED: false},
        &beside: {TRUSTED: true},
    }});
    two.write("a/.claude.json", &given.to_string());

    // No file of the account's own: none is made.
    two.carry(Agent::Claude, "a", "b");
    assert_eq!(two.read("b/.claude.json"), None);

    let theirs = json!({"numStartups": 3, "projects": {&beside: {"x": 1}}, "userID": "u"});
    two.write("b/.claude.json", &theirs.to_string());
    let lock = two.tmp.path().join("b/.claude.json.lock");
    fs::create_dir(&lock).unwrap();
    two.carry(Agent::Claude, "a", "b");
    let read = || serde_json::from_str::<Value>(&two.read("b/.claude.json").unwrap()).unwrap();
    assert_eq!(read(), theirs, "Claude Code is writing it");
    fs::remove_dir(&lock).unwrap();
    two.carry(Agent::Claude, "a", "b");
    let want = json!({"numStartups": 3, "userID": "u", "projects": {
        &beside: {"x": 1},
        &above: {TRUSTED: true},
    }});
    assert_eq!(read(), want);
    assert!(!lock.exists());
}

/// A Codex conversation's file, by when it began and whose it is.
fn rollout(at: &str, id: &str) -> String {
    format!("sessions/2026/12/{}/rollout-2026-12-{at}-{id}.jsonl", &at[..2])
}

#[test]
fn codexs_conversation_goes_along_in_all_its_parts_with_its_subagents() {
    let two = Two::new();
    let cwd = two.work.to_str().unwrap();
    let id = |n: u8| format!("019b5000-0000-7000-8000-00000000000{n}");
    let meta = |id: &str, parent: Option<&str>| {
        let mut payload = json!({"id": id, "cwd": cwd});
        if let Some(parent) = parent {
            let spawn = json!({"subagent": {"thread_spawn": {"parent_thread_id": parent}}});
            payload["source"] = spawn;
        }
        format!("{}\n", json!({"type": "session_meta", "payload": payload}))
    };
    let own = [
        (rollout("24T10-00-00", SID), meta(SID, None)),
        (rollout("25T09-00-00", &format!("{SID}_2")), meta(SID, None)),
        (rollout("24T10-05-00", &id(1)), meta(&id(1), Some(SID))),
        (rollout("24T10-06-00", &id(2)), meta(&id(2), Some(&id(1)))),
    ];
    for (file, text) in &own {
        two.write(&format!("a/{file}"), text);
    }
    for (file, text) in [
        (rollout("24T10-07-00", &id(3)), meta(&id(3), Some(OTHER))),
        (rollout("24T11-00-00", OTHER), meta(OTHER, None)),
        ("auth.json".to_owned(), "{}".to_owned()),
        ("history.jsonl".to_owned(), "{}".to_owned()),
    ] {
        two.write(&format!("a/{file}"), &text);
    }
    // Codex had pressed it there, and would take whichever is newer.
    two.write(&format!("b/{}.zst", own[0].0), "pressed");

    let plan = two.plan(Agent::Codex, "a", "b").unwrap();
    assert_eq!(plan.folder.as_deref(), Some(&*two.work));
    plan.copy().unwrap();
    let mut want: Vec<String> = own.iter().map(|(file, _)| file.clone()).collect();
    want.push(format!("{}.zst.replaced", own[0].0));
    want.sort();
    assert_eq!(two.all("b"), want);
    for (file, text) in &own {
        assert_eq!(two.read(&format!("b/{file}")).unwrap(), *text);
    }
    assert!(codex::has_thread(&two.side("b").folder, SID));

    // It went on in another folder: Codex goes by the last one, and asks where it is gone.
    let later = two.tmp.path().join("later");
    let context = json!({"type": "turn_context", "payload": {"cwd": later}});
    two.write(&format!("a/{}", own[1].0), &format!("{}{context}\n{{\"cut", own[1].1));
    assert_eq!(two.plan(Agent::Codex, "a", "b").unwrap().folder, None);
    fs::create_dir(&later).unwrap();
    assert_eq!(two.plan(Agent::Codex, "a", "b").unwrap().folder, Some(later));
}

#[test]
fn codexs_trust_is_repeated_for_the_conversations_folder() {
    let two = Two::new();
    let cwd = two.work.to_str().unwrap();
    let meta = json!({"type": "session_meta", "payload": {"id": SID, "cwd": cwd}});
    two.write(&format!("a/{}", rollout("24T10-00-00", SID)), &format!("{meta}\n"));
    let config = format!(
        "model = \"m\"\n[projects.'{cwd}']\ntrust_level = \"trusted\"\n\
         [projects.'/elsewhere']\ntrust_level = \"trusted\"\n"
    );
    two.write("a/config.toml", &config);
    two.carry(Agent::Codex, "a", "b");
    assert_eq!(two.read("b/config.toml"), None, "none is made");
    two.write("b/config.toml", "# mine\nmodel = \"n\"\n");
    two.carry(Agent::Codex, "a", "b");
    let text = two.read("b/config.toml").unwrap();
    assert!(text.starts_with("# mine\nmodel = \"n\"\n"), "{text}");
    assert_eq!(text.matches("trusted").count(), 1, "{text}");
    assert!(text.contains(cwd) && !text.contains("elsewhere"), "{text}");
    // What the user said there of the folder stays.
    let no = text.replace("\"trusted\"", "\"untrusted\"");
    two.write("b/config.toml", &no);
    two.carry(Agent::Codex, "a", "b");
    assert_eq!(two.read("b/config.toml").unwrap(), no);
}

#[test]
fn one_store_for_both_accounts_copies_nothing() {
    let two = Two::new();
    let log = format!("projects/{}/{SID}.jsonl", two.project);
    two.write(&format!("a/{log}"), &two.transcript());
    let plan = two.plan(Agent::Claude, "a", "a").unwrap();
    plan.copy().unwrap();
    assert_eq!((plan.folder.as_deref(), two.all("a")), (Some(&*two.work), vec![log]));
    let plan = two.plan(Agent::OpenCode, "a", "b").unwrap();
    plan.copy().unwrap();
    assert_eq!((plan.folder, two.all("b")), (None, Vec::new()));
}

#[test]
fn an_accounts_folder_is_the_one_its_agent_runs_with() {
    let system = SystemHomes {
        claude: "/home/.claude".into(),
        claude_config: "/home/.claude.json".into(),
        codex: "/home/.codex".into(),
        ..SystemHomes::default()
    };
    let side = |agent, account: Option<Value>| {
        Side::of(agent, account.as_ref(), Path::new("/home/.trunkr"), &system)
    };
    let login = json!({"id": "work", "kind": "login"});
    let theirs = side(Agent::Claude, Some(login)).unwrap();
    assert_eq!(theirs.claude_config, theirs.folder.join(".claude.json"));
    assert!(theirs.folder.starts_with("/home/.trunkr") && theirs.folder.ends_with("work"));
    // An API key runs on System's folder.
    let own = side(Agent::Claude, None);
    assert_eq!(own.as_ref().unwrap().claude_config, Path::new("/home/.claude.json"));
    assert_eq!(side(Agent::Claude, Some(json!({"id": "k", "kind": "api-key"}))), own);
    assert_eq!(side(Agent::Claude, Some(json!({"id": "../x", "kind": "login"}))), None);
    let codex = json!({"id": "work", "agent": "codex", "kind": "login"});
    assert!(side(Agent::Codex, Some(codex)).unwrap().folder.starts_with("/home/.trunkr"));
    assert_eq!(side(Agent::Codex, None).unwrap().folder, Path::new("/home/.codex"));
    // A Claude Code typed into a pane on a Codex account runs as System's.
    let codex = json!({"id": "work", "agent": "codex", "kind": "login"});
    assert_eq!(side(Agent::Claude, Some(codex)), own);
}

#[test]
fn an_agent_that_still_writes_is_waited_for() {
    let two = Two::new();
    let log = two.write(&format!("a/projects/{}/{SID}.jsonl", two.project), &two.transcript());
    let plan = two.plan(Agent::Claude, "a", "b").unwrap();
    let writer = std::thread::spawn(move || {
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(120));
            let mut file = File::options().append(true).open(&log).unwrap();
            io::Write::write_all(&mut file, b"{}\n").unwrap();
        }
        Instant::now()
    });
    let start = Instant::now();
    plan.settle();
    let end = Instant::now();
    assert!(end > writer.join().unwrap(), "it had written all");
    assert!(start.elapsed() < QUIET_MOST + Duration::from_secs(1));
}

#[test]
fn a_yes_in_the_app_is_noted_where_claude_code_reads_it() {
    let two = Two::new();
    let (config, work) = (two.tmp.path().join("a/.claude.json"), two.work.to_str().unwrap());
    assert!(!claude_trusts(&config, work));
    trust_for_claude(&config, work).unwrap();
    assert!(claude_trusts(&config, work), "kept before Claude Code's first start too");
    two.write("a/.claude.json", &json!({"userID": "u"}).to_string());
    trust_for_claude(&config, work).unwrap();
    assert!(claude_trusts(&config, work));
    let below = two.work.join("sub");
    assert!(claude_trusts(&config, below.to_str().unwrap()), "a folder inside it too");
    let beside = format!("{work}-other");
    assert!(!claude_trusts(&config, &beside));
    assert!(two.read("a/.claude.json").unwrap().contains("userID"));
}
