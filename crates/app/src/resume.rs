//! Resume agent sessions at the start (Electron #1224, `session-resume.ts`): a pane the start
//! restores types `claude --resume <id>` for the Claude Code session it was running, when Claude
//! Code will find that session. Every other pane, and every
//! pane whose session is gone, starts exactly as without the feature, with no message.
//! The rules are `manifold_pulse::agent_session`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use manifold_config::repair::Config;
use manifold_core::layout::PaneId;
use manifold_core::shell::PaneLaunch;
use manifold_pulse::agent_session::{
    TranscriptCheck, resume_sessions_on, resume_start_lines, session_transcript_exists,
};
use serde_json::Value;

use crate::launch::Launch;

/// What the start's restore resumes: the sessions the saved panes were running, and where their
/// transcripts would be.
pub struct Resumes {
    sessions: HashMap<PaneId, String>,
    accounts: Vec<Value>,
    manifold_home: PathBuf,
    system_dir: PathBuf,
    home: PathBuf,
}

impl Resumes {
    /// For the restored `sessions`, under the user's setting; nothing resumes without it, or
    /// where the app cannot tell where Claude Code keeps its sessions.
    pub fn plan(config: &Config, sessions: HashMap<PaneId, String>) -> Option<Resumes> {
        if !resume_sessions_on(config.get("settings")) {
            return None;
        }
        let accounts = config.get("claudeAccounts").and_then(Value::as_array);
        Some(Resumes {
            sessions,
            accounts: accounts.cloned().unwrap_or_default(),
            manifold_home: manifold_config::paths::manifold_home()?,
            system_dir: crate::pulse::claude_dir()?,
            home: manifold_config::paths::home_dir().unwrap_or_default(),
        })
    }

    /// The session pane `id` ran when the app last saved: a pane whose program ran on in its
    /// holder still runs it (#765), and remembers it for a later start.
    pub fn session(&self, id: PaneId) -> Option<String> {
        self.sessions.get(&id).cloned()
    }

    /// Pane `id` resumes its session: `launch`'s lines become the resume, and the session is
    /// handed back. `None` leaves the pane as it was: no session, an SSH pane, a pane without a
    /// folder of its own, one that runs without its account (no `claude` may run there at all) or
    /// without its start command (not confirmed here, #500), a start command the resume cannot
    /// join, or a session Claude Code would not find.
    pub fn apply(&self, id: PaneId, pane: &PaneLaunch, launch: &mut Launch) -> Option<String> {
        let sid = self.sessions.get(&id)?;
        if pane.ssh.is_some() || launch.account_error.is_some() || launch.held.is_some() {
            return None;
        }
        let cwd = pane.cwd.as_deref()?.to_str()?;
        let check = TranscriptCheck {
            accounts: &self.accounts,
            manifold_home: &self.manifold_home,
            system_dir: &self.system_dir,
            home: &self.home,
            now: SystemTime::now(),
        };
        if !session_transcript_exists(sid, pane.account.as_deref(), cwd, &check) {
            return None;
        }
        launch.lines = resume_start_lines(&launch.lines, sid)?;
        Some(sid.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_pulse::memory::mangle_project_dir;
    use manifold_term::SpawnSpec;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    struct Machine {
        tmp: tempfile::TempDir,
        resumes: Resumes,
        project: PathBuf,
    }

    /// Pane 1 was running SID in `project`, and its transcript is where System's claude looks.
    fn machine() -> Machine {
        let tmp = tempfile::tempdir().unwrap();
        let system = tmp.path().join("dot-claude");
        let project = tmp.path().join("work");
        fs::create_dir_all(&project).unwrap();
        let dir = system.join("projects").join(mangle_project_dir(&project.to_string_lossy()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{SID}.jsonl")), "{}\n").unwrap();
        let resumes = Resumes {
            sessions: HashMap::from([(1, SID.to_owned())]),
            accounts: vec![json!({"id": "acc-1", "kind": "login"})],
            manifold_home: tmp.path().join("manifold-home"),
            system_dir: system,
            home: tmp.path().join("home"),
        };
        Machine { tmp, resumes, project }
    }

    fn pane(cwd: &Path) -> PaneLaunch {
        PaneLaunch { cwd: Some(cwd.to_owned()), ..PaneLaunch::default() }
    }

    fn launch(lines: &[&str]) -> Launch {
        Launch {
            spec: SpawnSpec {
                program: PathBuf::from("/bin/bash"),
                args: Vec::new(),
                cwd: PathBuf::from("/"),
                env: Vec::new(),
            },
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
            account_error: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
        }
    }

    #[test]
    fn a_pane_whose_session_claude_code_will_find_types_the_resume() {
        let m = machine();
        let mut started = launch(&[]);
        assert_eq!(m.resumes.apply(1, &pane(&m.project), &mut started).as_deref(), Some(SID));
        assert_eq!(started.lines, [format!("claude --resume {SID}")]);
        let mut own = launch(&["claude --model opus"]);
        assert!(m.resumes.apply(1, &pane(&m.project), &mut own).is_some());
        assert_eq!(own.lines, [format!("claude --model opus --resume {SID}")]);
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
        assert!(has(&main, "shells.push((id, launch, shell.resumed(resumed)))"));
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
        unchanged(2, pane(&m.project), launch(&[]));
        // An SSH pane.
        let ssh =
            PaneLaunch { ssh: Some(json!({"kind": "profile", "id": "p"})), ..pane(&m.project) };
        unchanged(1, ssh, launch(&[]));
        // No folder of its own.
        unchanged(1, PaneLaunch::default(), launch(&[]));
        // A pane that runs without its account: no claude may run there at all.
        let mut failed = launch(&[]);
        failed.account_error = Some("The stored API key cannot be read".into());
        unchanged(1, pane(&m.project), failed);
        // #500: one that starts without its command, which waits for a click here.
        let mut held = launch(&[]);
        held.held = Some("claude".into());
        unchanged(1, pane(&m.project), held);
        // A start command the resume cannot join.
        unchanged(1, pane(&m.project), launch(&["npm run dev"]));
        // Under another account than the one the session ran under.
        let login = PaneLaunch { account: Some("acc-1".into()), ..pane(&m.project) };
        unchanged(1, login, launch(&[]));
        // In another folder.
        let other = m.tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        unchanged(1, pane(&other), launch(&[]));
    }
}
