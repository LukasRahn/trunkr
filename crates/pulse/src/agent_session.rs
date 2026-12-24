//! Resume agent sessions (Electron #1224): a pane the start restores
//! continues the Claude Code session it was running, instead of starting `claude` from nothing.
//! Ported from Electron's `shared/agent-session.ts` (which session a pane remembers, how it rides
//! the session snapshot, what is typed at the restore) and `main/resume-session.ts` (whether Claude
//! Code will FIND that session).
//!
//! Claude Code only, local panes only: an SSH pane runs Claude on the far side, where our hook is
//! not installed, so there is no session id to remember.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use manifold_config::paths::is_safe_id;
use manifold_core::js::{js_space, js_truthy};
use manifold_core::shell::resolve_spawn_cwd;
use serde_json::Value;

use crate::accounts::profile_dir;
use crate::memory::mangle_project_dir;
use crate::{Agent, Key, PulseInfo, Status, is_session_id};

/// The session a pane remembers for a resume, after one status (`nextAgentSession`). It follows
/// whether the agent is still IN the pane:
/// - a status that carries a valid sid is a live session (`ready` from SessionStart included);
/// - key `idle` is SessionEnd: the agent left, forget it;
/// - the shell's exit and no status at all (a restart) forget it too;
/// - an SSH pane never remembers one, whatever its PTY claims;
/// - another agent's status (#283): Claude left the pane, forget it;
/// - anything else (a line without a sid) keeps what was there.
pub fn next_agent_session(
    prev: Option<&str>,
    info: Option<&PulseInfo>,
    ssh: bool,
) -> Option<String> {
    // Another agent in the pane (#283): the Claude session has left it.
    let live = |i: &&PulseInfo| i.agent == Agent::Claude && i.status != Status::Exited;
    let info = info.filter(|i| !ssh && live(i) && i.key != Some(Key::Idle))?;
    // Checked again: the id came off a PTY, and it ends up typed into a shell.
    match info.sid.as_deref().filter(|sid| is_session_id(sid)) {
        Some(sid) => Some(sid.to_owned()),
        None => prev.map(str::to_owned),
    }
}

/// Words in the last start line that mean the user's own command already picks a session (or is
/// not an interactive session at all): a `--resume` appended there would contradict it. `--x=y` is
/// compared by the part before `=`. Wider than needed on purpose: an extra entry only means a plain
/// start where a resume could have been, never the other way round. Beyond Electron: `--`, after
/// which an appended `--resume <id>` would be prompt text, not an option.
const SESSION_FLAGS: [&str; 10] = [
    "--",
    "-r",
    "--resume",
    "-c",
    "--continue",
    "-p",
    "--print",
    "--session-id",
    "--fork-session",
    "--from-pr",
];

/// What an argument of that line may consist of for a resume to be appended to it
/// (`^[\w@+=:,./-]+$`). No quote, no `;`, `&`, `|`, `<`, `>`, `$`, `%`, `^`, `(`, backtick or
/// anything else a shell acts on: appended after `claude a && b`, the resume would land on `b`.
fn plain_word(w: &str) -> bool {
    !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@+=:,./-".contains(&b))
}

/// Whether `line` starts Claude Code interactively in a way a `--resume <sid>` can be appended to.
/// Words as JavaScript's `split(/\s+/)` takes them (`js_space`).
fn resumable_claude_line(line: &str) -> bool {
    let words: Vec<&str> = line.split(js_space).filter(|w| !w.is_empty()).collect();
    if words.first() != Some(&"claude") {
        return false;
    }
    // `claude "fix the bug"` starts a NEW conversation with that prompt; only flags may follow.
    if words.get(1).is_some_and(|w| !w.starts_with('-')) {
        return false;
    }
    words[1..].iter().all(|w| {
        let flag = w.split('=').next().unwrap_or_default();
        plain_word(w) && !SESSION_FLAGS.contains(&flag)
    })
}

/// The lines a restored pane types to continue `sid` (`resumeStartLines`), the ONE place the
/// resume line is built, or `None` to type the pane's own lines unchanged:
/// - no lines: `claude --resume <sid>`;
/// - the LAST line starts Claude interactively and picks no session of its own: that line gets
///   ` --resume <sid>` appended, so it is the one claude;
/// - anything else: `None`. A pane whose start command is `npm run dev` must not get `claude`
///   typed after it: the program in front would read it as its input.
///
/// `sid` is checked HERE again, right before it becomes part of a command line: it came off a PTY
/// and through the config file. The charset is `[A-Za-z0-9_-]` with no leading `-`, so no shell
/// can split, expand or redirect it and claude cannot read it as an option.
pub fn resume_start_lines(lines: &[String], sid: &str) -> Option<Vec<String>> {
    if !is_session_id(sid) {
        return None;
    }
    let Some((last, before)) = lines.split_last() else {
        return Some(vec![format!("claude --resume {sid}")]);
    };
    if !resumable_claude_line(last) {
        return None;
    }
    let mut out = before.to_vec();
    out.push(format!("{last} --resume {sid}"));
    Some(out)
}

/// Whether a leaf is an SSH pane: its `ssh` is truthy, as JavaScript reads `tree.ssh ? … : …`.
fn is_ssh(leaf: &Value) -> bool {
    leaf.get("ssh").is_some_and(js_truthy)
}

/// `tree` with every leaf's `agentSession` set from `session_of(leaf id)` (`withAgentSessions`):
/// the session snapshot (`lastLayout`) is the only tree that may carry one. A leaf whose answer is
/// not a valid sid, and every SSH leaf, carries none (an old value is removed, never kept).
pub fn with_agent_sessions(tree: &Value, session_of: &impl Fn(&str) -> Option<String>) -> Value {
    let mut out = tree.clone();
    if tree.get("type").and_then(Value::as_str) == Some("split") {
        if let Some(children) = tree.get("children").and_then(Value::as_array) {
            out["children"] = children.iter().map(|c| with_agent_sessions(c, session_of)).collect();
        }
        return out;
    }
    let Some(leaf) = out.as_object_mut() else { return out };
    leaf.shift_remove("agentSession");
    if !is_ssh(tree) {
        let id = tree.get("id").and_then(Value::as_str).unwrap_or_default();
        if let Some(sid) = session_of(id).filter(|s| is_session_id(s)) {
            leaf.insert("agentSession".into(), sid.into());
        }
    }
    out
}

/// The leaves of `tree` that remember a session, as (leaf id, sid): local leaves with a valid sid,
/// the same rule a resume applies.
pub fn remembered_sessions(tree: &Value) -> Vec<(String, String)> {
    if tree.get("type").and_then(Value::as_str) == Some("split") {
        let children = tree.get("children").and_then(Value::as_array);
        return children.into_iter().flatten().flat_map(remembered_sessions).collect();
    }
    let sid = tree.get("agentSession").and_then(Value::as_str).filter(|s| is_session_id(s));
    let id = tree.get("id").and_then(Value::as_str);
    match (id, sid) {
        (Some(id), Some(sid)) if !is_ssh(tree) => vec![(id.to_owned(), sid.to_owned())],
        _ => Vec::new(),
    }
}

/// The user's "Resume agent sessions" (`resumeSessionsOn`). ABSENT MEANS ON: only an explicit
/// `false` turns it off.
pub fn resume_sessions_on(settings: Option<&Value>) -> bool {
    settings.and_then(|s| s.get("resumeAgentSessions")) != Some(&Value::Bool(false))
}

/// Claude Code deletes transcripts older than its `cleanupPeriodDays` (default 30) at EVERY start,
/// so an older one would be gone by the time `--resume` looks. A day short of that default, so a
/// clock wobble cannot land on the edge. A user's own shorter `cleanupPeriodDays` is not read: a
/// resume it beats prints "No conversation found", the known cost.
pub const MAX_TRANSCRIPT_AGE: Duration = Duration::from_secs(29 * 24 * 60 * 60);

/// Where a transcript check looks: the machine's folders, and what the config says of accounts.
pub struct TranscriptCheck<'a> {
    /// `claudeAccounts` as the config has them now.
    pub accounts: &'a [Value],
    /// Manifold's home (`~/.manifold`), under which a login account keeps its profile.
    pub manifold_home: &'a Path,
    /// The System profile: Claude Code's own folder.
    pub system_dir: &'a Path,
    /// This device's home, where a spawn whose folder is gone starts.
    pub home: &'a Path,
    pub now: SystemTime,
}

impl TranscriptCheck<'_> {
    /// The profile folder the pane's `claude` runs under, as its spawn sets it: a login account's
    /// own folder, else (an API-key account, or none) the System profile. An account id that is
    /// malformed or not in the config is `None`: that pane's session was never recorded anywhere
    /// this could answer for.
    fn profile_root(&self, account: Option<&str>) -> Option<std::path::PathBuf> {
        let Some(id) = account else { return Some(self.system_dir.to_path_buf()) };
        if !is_safe_id(id) {
            return None;
        }
        let entry =
            self.accounts.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id))?;
        match entry.get("kind").and_then(Value::as_str) {
            Some("login") => profile_dir(self.manifold_home, id),
            _ => Some(self.system_dir.to_path_buf()),
        }
    }
}

/// Whether Claude Code will find session `sid` for a pane under `account` in `cwd`
/// (`sessionTranscriptExists`): `<profile>/projects/<mangled spawn folder>/<sid>.jsonl` is a
/// regular file younger than [`MAX_TRANSCRIPT_AGE`]. A mismatch can only mean "not found", which is
/// a plain start, never a wrong session: the id itself is what is looked for.
///
/// `sid` is shape-checked HERE and never joined into a path: the project folder is LISTED and its
/// entry names compared. `cwd` becomes a folder name only through `mangle_project_dir`, whose
/// output has no separator and no dot.
pub fn session_transcript_exists(
    sid: &str,
    account: Option<&str>,
    cwd: &str,
    check: &TranscriptCheck,
) -> bool {
    if !is_session_id(sid) || cwd.is_empty() {
        return false;
    }
    let Some(root) = check.profile_root(account) else { return false };
    let spawn = resolve_spawn_cwd(Some(Path::new(cwd)), Path::is_dir, check.home);
    let project = mangle_project_dir(&spawn.to_string_lossy());
    if project.is_empty() {
        return false;
    }
    let want = format!("{sid}.jsonl");
    let dir = root.join("projects").join(project);
    let Ok(entries) = fs::read_dir(&dir) else { return false };
    // The entry's own type, not through a link: a link is not a transcript Claude Code wrote.
    let hit = entries
        .flatten()
        .find(|e| e.file_name() == want.as_str() && e.file_type().is_ok_and(|t| t.is_file()));
    let Some(hit) = hit else { return false };
    // Its age, through the NAME the listing returned: still no path built from the sid.
    let Ok(modified) = fs::metadata(dir.join(hit.file_name())).and_then(|m| m.modified()) else {
        return false;
    };
    match check.now.duration_since(modified) {
        Ok(age) => age < MAX_TRANSCRIPT_AGE,
        // Written "in the future" (a clock that moved): as young as can be.
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests;
