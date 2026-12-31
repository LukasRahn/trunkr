//! Resume agent sessions at the start: a pane the start restores types `claude --resume <id>`,
//! `codex resume <id>` or `opencode --session <id>` for the conversation its agent was in, when the
//! agent will find that one. Every other pane, and every pane whose conversation is gone, starts
//! exactly as without the feature, with no message. The rules are `trunkr_pulse::agent_session`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::agents;
use trunkr_core::layout::PaneId;
use trunkr_core::session::Conversation;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::agent_folder::checkout_of;
use trunkr_pulse::agent_session::{
    Say, Thread, TranscriptCheck, kept_for, resume_lines, resume_sessions_on,
    session_transcript_exists,
};
use trunkr_pulse::{Agent, codex};

use crate::launch::{LateResume, Launch};

/// What the start's restore resumes: the conversations the saved panes' agents were in, and where
/// those would be.
#[derive(Clone)]
pub struct Resumes {
    sessions: HashMap<PaneId, Thread>,
    /// The worktree a pane's agent was in that is gone by now: Claude Code finds what it kept for
    /// that one from the project's own folder too.
    left: HashMap<PaneId, String>,
    accounts: Vec<Value>,
    trunkr_home: PathBuf,
    system_dir: PathBuf,
    /// Codex's own folder.
    codex_dir: PathBuf,
    home: PathBuf,
    /// The panes whose agents were at work, and go on by themselves.
    pub go_on: HashSet<PaneId>,
}

impl Resumes {
    /// For the restored `sessions` of panes that `left` a worktree since
    /// ([`trunkr_core::session::Restored::leave_gone`]) or did not, under the user's setting; nothing
    /// resumes without it, or where the app cannot tell where Claude Code keeps its sessions.
    pub fn plan(
        config: &Config,
        sessions: HashMap<PaneId, Conversation>,
        left: HashMap<PaneId, String>,
    ) -> Option<Resumes> {
        resume_sessions_on(config.get("settings")).then(|| Self::of(config, sessions, left))?
    }

    /// [`Self::plan`] whatever the setting says.
    fn of(
        config: &Config,
        sessions: HashMap<PaneId, Conversation>,
        left: HashMap<PaneId, String>,
    ) -> Option<Resumes> {
        let accounts = config.get("claudeAccounts").and_then(Value::as_array);
        let thread = |(pane, (agent, id)): (PaneId, Conversation)| {
            Some((pane, Thread::recorded(&agent, &id)?))
        };
        Some(Resumes {
            sessions: sessions.into_iter().filter_map(thread).collect(),
            left,
            accounts: accounts.cloned().unwrap_or_default(),
            trunkr_home: trunkr_config::paths::trunkr_home()?,
            system_dir: crate::pulse::claude_dir()?,
            codex_dir: crate::agents::system_homes().codex,
            home: trunkr_config::paths::home_dir().unwrap_or_default(),
            go_on: HashSet::new(),
        })
    }

    /// Whether the agent of pane `id` was at work and goes on by itself.
    pub fn goes_on(&self, id: PaneId) -> bool {
        self.go_on.contains(&id)
    }

    /// The conversation pane `id` was in when the app last saved: a pane whose program ran on in
    /// its holder still is (#765), and remembers it for a later start.
    pub fn session(&self, id: PaneId) -> Option<Thread> {
        self.sessions.get(&id).cloned()
    }

    /// Pane `id` resumes its conversation: `launch`'s lines become the resume, and the
    /// conversation is handed back. So it is, with nothing changed, by a pane that runs without its
    /// account (no agent may run there at all) or without its start command (not confirmed here,
    /// #500): it waits for a later start. `None` leaves the pane as it was: no conversation, an SSH
    /// pane, a start command the resume cannot join, or a conversation the agent would not find. One
    /// that only another computer can tell of is handed back too, and looked for as the pane starts
    /// ([`Launch::far`]): not found, it types nothing of it.
    pub fn apply(&self, id: PaneId, pane: &PaneLaunch, launch: &mut Launch) -> Option<Thread> {
        let thread = self.sessions.get(&id)?;
        if pane.ssh.is_some() {
            return None;
        }
        if launch.account_error.is_some() || launch.held.is_some() {
            return Some(thread.clone());
        }
        let def = agents::find(thread.agent.name())?;
        let lines = resume_lines(def, &launch.lines, &thread.id, Say::Nothing)?;
        let there = match thread.agent {
            Agent::Claude => self.claude_finds(id, &thread.id, pane, launch),
            Agent::Codex => codex::has_thread(self.codex_home(launch), &thread.id),
            // One database for all accounts; only OpenCode reads it.
            Agent::OpenCode => true,
            Agent::Program => false,
        };
        if there {
            launch.lines = lines;
            let home = self.codex_home(launch);
            if thread.agent == Agent::Codex && codex::folder::lost_its_folder(home, &thread.id) {
                codex::folder::resume_here(&thread.id, &mut launch.lines);
            }
        } else {
            let far = launch.far.as_mut().filter(|_| thread.agent == Agent::Claude)?;
            let (resumes, sid, account) = (self.clone(), thread.id.clone(), pane.account.clone());
            let finds = move |cwd: &Path| resumes.kept_for_main(&sid, account.as_deref(), cwd);
            far.resume = Some(LateResume { lines, finds: Box::new(finds) });
        }
        Some(thread.clone())
    }

    /// The folder the Codex of `launch`'s shell will keep its conversations in: the one an account
    /// names, else Codex's own.
    fn codex_home<'a>(&'a self, launch: &'a Launch) -> &'a Path {
        let named = launch.spec.env.iter().rev().find(|(key, _)| key == codex::HOME_VAR);
        named.and_then(|(_, dir)| dir.as_deref()).map_or(&self.codex_dir, Path::new)
    }

    /// Whether Claude Code would find session `sid` of pane `id`; it looks for it by the folder
    /// `launch`'s shell starts in, in a linked worktree by its main checkout too
    /// ([`Self::kept_for_main`]), and by the worktree the pane left. A folder on another computer is
    /// not looked at here, so what only that one says of it is left out.
    fn claude_finds(&self, id: PaneId, sid: &str, pane: &PaneLaunch, launch: &Launch) -> bool {
        let Some(cwd) = launch.spec.cwd.to_str() else { return false };
        let (account, check) = (pane.account.as_deref(), self.check());
        let kept = |folder: &str| kept_for(sid, account, folder, &check);
        let here = match launch.far.is_some() {
            true => kept(cwd),
            false => {
                session_transcript_exists(sid, account, cwd, &check)
                    || self.kept_for_main(sid, account, &launch.spec.cwd)
            }
        };
        here || self.left.get(&id).is_some_and(|folder| kept(folder))
    }

    /// Whether Claude Code keeps session `sid` for the main checkout of the linked worktree `cwd` is
    /// in: one that went into the worktree may be kept there. Looks at that folder.
    fn kept_for_main(&self, sid: &str, account: Option<&str>, cwd: &Path) -> bool {
        let main = cwd.to_str().and_then(checkout_of);
        let main = main.as_deref().and_then(Path::to_str);
        main.is_some_and(|main| session_transcript_exists(sid, account, main, &self.check()))
    }

    fn check(&self) -> TranscriptCheck<'_> {
        TranscriptCheck {
            accounts: &self.accounts,
            trunkr_home: &self.trunkr_home,
            system_dir: &self.system_dir,
            home: &self.home,
            now: SystemTime::now(),
        }
    }
}

/// Pane `id`, which did not start its agent before or was closed, starts again: the conversation
/// `thread` that waited in it goes on. `left`: the worktree the pane was in that is gone by now. The
/// setting is about a start of the app: it says nothing here.
pub fn again(
    config: &Config,
    id: PaneId,
    thread: Thread,
    left: Option<String>,
    pane: &PaneLaunch,
    launched: &mut Result<Launch, String>,
) -> Option<Thread> {
    let conversation = (thread.agent.name().to_owned(), thread.id.clone());
    let left = left.map(|left| (id, left)).into_iter().collect();
    let resumes = Resumes::of(config, HashMap::from([(id, conversation)]), left)?;
    match launched {
        Ok(launch) => resumes.apply(id, pane, launch),
        Err(_) => Some(thread),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::Far;
    use serde_json::json;
    use std::fs;
    use trunkr_pulse::memory::mangle_project_dir;
    use trunkr_term::SpawnSpec;

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    struct Machine {
        tmp: tempfile::TempDir,
        resumes: Resumes,
        project: PathBuf,
    }

    /// Pane 1 was running SID in `project`, and its transcript is where System's claude looks.
    fn machine() -> Machine {
        // By its true path: macOS' temp folder lies behind a link.
        let temp = std::env::temp_dir();
        let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
        let tmp = tempfile::tempdir_in(temp).unwrap();
        let system = tmp.path().join("dot-claude");
        let project = tmp.path().join("work");
        fs::create_dir_all(&project).unwrap();
        let dir = system.join("projects").join(mangle_project_dir(&project.to_string_lossy()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{SID}.jsonl")), "{}\n").unwrap();
        let resumes = Resumes {
            sessions: HashMap::from([
                (1, thread(Agent::Claude)),
                (3, thread(Agent::Codex)),
                (4, thread(Agent::OpenCode)),
            ]),
            left: HashMap::new(),
            accounts: vec![json!({"id": "acc-1", "kind": "login"})],
            trunkr_home: tmp.path().join("trunkr-home"),
            system_dir: system,
            codex_dir: tmp.path().join("dot-codex"),
            home: tmp.path().join("home"),
            go_on: HashSet::new(),
        };
        Machine { tmp, resumes, project }
    }

    fn thread(agent: Agent) -> Thread {
        Thread::new(agent, SID).unwrap()
    }

    fn pane() -> PaneLaunch {
        PaneLaunch::default()
    }

    /// A shell in the folder `cwd`.
    fn launch(cwd: &Path, lines: &[&str]) -> Launch {
        Launch {
            spec: SpawnSpec {
                program: PathBuf::from("/bin/bash"),
                args: Vec::new(),
                cwd: cwd.to_owned(),
                env: Vec::new(),
            },
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
            account_error: None,
            ready: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
            start: Default::default(),
            after: None,
            far: None,
        }
    }

    #[test]
    fn a_pane_whose_session_claude_code_will_find_types_the_resume() {
        let m = machine();
        let mut started = launch(&m.project, &[]);
        let resumed = m.resumes.apply(1, &pane(), &mut started);
        assert_eq!(resumed, Some(thread(Agent::Claude)));
        assert_eq!(started.lines, [format!("claude --resume {SID}")]);
        let mut own = launch(&m.project, &["claude --model opus"]);
        assert!(m.resumes.apply(1, &pane(), &mut own).is_some());
        assert_eq!(own.lines, [format!("claude --model opus --resume {SID}")]);
    }

    /// Its folder on a server that may not answer is not looked for: what Claude Code keeps of it is
    /// on this computer.
    #[test]
    fn a_session_in_a_folder_on_a_server_is_found_without_the_server() {
        let m = machine();
        fs::remove_dir(&m.project).unwrap();
        let mut started = launch(&m.project, &[]);
        assert_eq!(m.resumes.apply(1, &pane(), &mut started), None, "a folder that is gone");
        started.far = Some(Far::default());
        assert!(m.resumes.apply(1, &pane(), &mut started).is_some());
        assert_eq!(started.lines, [format!("claude --resume {SID}")]);
        assert!(started.far.unwrap().resume.is_none(), "nothing is left to look for");
    }

    /// WHEN a session on a server went into a worktree THEN it is found by the main checkout too, as
    /// on this computer, but only as the pane starts: the server says which one that is.
    #[test]
    fn a_session_from_the_main_checkout_on_a_server_is_found_as_the_pane_starts() {
        let mut m = machine();
        let (main, worktree) = (&m.project, m.tmp.path().join("fix"));
        let git = main.join(".git").join("worktrees").join("fix");
        fs::create_dir_all(&git).unwrap();
        fs::create_dir(&worktree).unwrap();
        let points = format!("gitdir: {}\n", git.display());
        fs::write(worktree.join(".git"), points).unwrap();
        fs::write(git.join("gitdir"), format!("{}\n", worktree.join(".git").display())).unwrap();
        fs::write(git.join("commondir"), "../..\n").unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/fix\n").unwrap();
        let resumes = [format!("claude --resume {SID}")];
        let mut near = launch(&worktree, &["claude"]);
        assert!(m.resumes.apply(1, &pane(), &mut near).is_some());
        assert_eq!(near.lines, resumes);

        let starts = |m: &Machine, folder: &Path| {
            let mut far = launch(folder, &["claude"]);
            far.far = Some(Far::default());
            let resumed = m.resumes.apply(1, &pane(), &mut far);
            assert_eq!(resumed, Some(thread(Agent::Claude)), "forgotten before anybody looked");
            assert_eq!(far.lines, ["claude"], "nothing looked yet");
            far.make_ready().unwrap();
            far.lines
        };
        assert_eq!(starts(&m, &worktree), resumes);
        // One it does not find starts as without it.
        let other = m.tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        assert_eq!(starts(&m, &other), ["claude"]);
        m.resumes.system_dir = m.tmp.path().join("elsewhere");
        assert_eq!(starts(&m, &worktree), ["claude"]);
    }

    /// A pane that starts without its agent types no resume, and its conversation is not forgotten.
    #[test]
    fn a_conversation_waits_in_a_pane_that_starts_without_its_agent() {
        let m = machine();
        // It runs without its account: no claude may run there at all.
        let mut failed = launch(&m.project, &[]);
        failed.account_error = Some("The stored API key cannot be read".into());
        // #500: it starts without its command, which waits for a click here.
        let mut held = launch(&m.project, &[]);
        held.held = Some("claude".into());
        for mut started in [failed, held] {
            let waits = m.resumes.apply(1, &pane(), &mut started);
            assert_eq!((waits, started.lines), (Some(thread(Agent::Claude)), Vec::new()));
        }
    }

    /// The worktree a session went into is gone: Claude Code goes on with it in the project's folder.
    #[test]
    fn a_session_whose_worktree_is_gone_goes_on_where_it_came_from() {
        let mut m = machine();
        let shop = m.tmp.path().join("shop");
        fs::create_dir_all(&shop).unwrap();
        fs::remove_dir(&m.project).unwrap();
        assert_eq!(m.resumes.apply(1, &pane(), &mut launch(&shop, &["claude"])), None);
        m.resumes.left = HashMap::from([(1, m.project.to_string_lossy().into_owned())]);
        let mut back = launch(&shop, &["claude"]);
        assert!(m.resumes.apply(1, &pane(), &mut back).is_some());
        assert_eq!(back.lines, [format!("claude --resume {SID}")]);
    }

    /// Codex by the conversation's file in the folder the pane's account names, OpenCode always: its
    /// accounts share one database, which only OpenCode reads.
    #[test]
    fn codex_and_opencode_panes_resume_theirs() {
        let m = machine();
        let resumed = |id, started: &mut Launch| m.resumes.apply(id, &pane(), started);
        let mut opencode = launch(&m.project, &["opencode --auto"]);
        assert_eq!(resumed(4, &mut opencode), Some(thread(Agent::OpenCode)));
        assert_eq!(opencode.lines, [format!("opencode --auto --session {SID}")]);

        let has_it = |home: &Path| {
            let day = home.join("sessions").join("2026").join("12").join("25");
            fs::create_dir_all(&day).unwrap();
            fs::write(day.join(format!("rollout-2026-12-25T07-16-00-{SID}.jsonl")), "").unwrap();
        };
        let account = m.tmp.path().join("account");
        let on_account = || {
            let mut started = launch(&m.project, &["codex"]);
            let dir = account.to_string_lossy().into_owned();
            started.spec.env = vec![("CODEX_HOME".into(), Some(dir))];
            started
        };
        has_it(&m.tmp.path().join("dot-codex"));
        let mut codex = launch(&m.project, &["codex"]);
        assert_eq!(resumed(3, &mut codex), Some(thread(Agent::Codex)));
        assert_eq!(codex.lines, [format!("codex resume {SID}")]);
        let mut other = on_account();
        assert_eq!((resumed(3, &mut other), other.lines), (None, vec!["codex".to_owned()]));
        has_it(&account);
        assert!(resumed(3, &mut on_account()).is_some());

        // The folder it went on in last has another name by now: Codex is not left to ask.
        let day = m.tmp.path().join("dot-codex/sessions/2026/12/25");
        let row = json!({"type": "turn_context", "payload": {"cwd": m.tmp.path().join("shop")}});
        let file = day.join(format!("rollout-2026-12-25T07-16-00-{SID}.jsonl"));
        fs::write(file, row.to_string()).unwrap();
        let mut renamed = launch(&m.project, &["codex"]);
        assert!(resumed(3, &mut renamed).is_some());
        assert_eq!(renamed.lines, [format!("codex resume --cd . {SID}")]);
    }

    /// What only a launch of the app reaches, so read in its code: the start puts each restored
    /// pane's launch through `apply` and tells its shell what it resumed, and the quit is decided
    /// before its last write (a write after the shells end would forget every session). What a
    /// pane remembers and the snapshot records is a window test's (`workspace::agent`,
    /// `the_snapshot_records_a_panes_session_until_the_quit`).
    #[test]
    fn the_start_and_the_quit_are_wired_for_the_resume() {
        use crate::source_text::{code, find, has};
        let main = code(include_str!("main.rs"));
        assert!(has(&main, "(Ok(started), Some(resumes)) => resumes.apply(id, &launch, started),"));
        assert!(has(&main, "pending.named(&launch).resumed(resumed)"));
        assert!(has(&main, "Starting::begin(id, launched, label, theme, None, start)"));
        let quit = code(include_str!("workspace/quit.rs"));
        let decided = find(&quit, "self.quit.under_way = true;").unwrap();
        assert!(decided < find(&quit, "self.flush(cx);").unwrap());
    }

    #[test]
    fn every_other_pane_starts_as_it_would_have() {
        let m = machine();
        let unchanged = |id: PaneId, pane: PaneLaunch, mut started: Launch| {
            let before = started.lines.clone();
            let resumed = m.resumes.apply(id, &pane, &mut started);
            assert_eq!((resumed, &started.lines), (None, &before));
        };
        // Another pane, which remembers nothing.
        unchanged(2, pane(), launch(&m.project, &[]));
        // An SSH pane.
        let ssh = PaneLaunch { ssh: Some(json!({"kind": "profile", "id": "p"})), ..pane() };
        unchanged(1, ssh, launch(&m.project, &[]));
        // A start command the resume cannot join.
        unchanged(1, pane(), launch(&m.project, &["npm run dev"]));
        // Under another account than the one the session ran under.
        let login = PaneLaunch { account: Some("acc-1".into()), ..pane() };
        unchanged(1, login, launch(&m.project, &[]));
        // In another folder.
        let other = m.tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        unchanged(1, pane(), launch(&other, &[]));
    }
}
