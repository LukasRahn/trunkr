//! Resume agent sessions: a pane the start restores goes on with the conversation its agent was in,
//! instead of starting the agent from nothing. Here is which conversation a pane remembers, how it
//! rides the session snapshot, what is typed at the restore, and whether Claude Code will FIND its
//! one. Claude Code and OpenCode name theirs with each status; Codex's is found in its files
//! ([`crate::codex::thread_in`]).
//!
//! Local panes only: an SSH pane runs its agent on the far side, where neither our hook nor its
//! files are, so there is no id to remember.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use trunkr_config::paths::is_safe_id;
use trunkr_core::agent_programs::Version;
use trunkr_core::agents::{AgentDef, Resume};
use trunkr_core::js::{js_space, js_truthy};
use trunkr_core::layout::{PaneId, pane_of};
use trunkr_core::shell::resolve_spawn_cwd;
use trunkr_core::tree::{all_leaves, map_leaves};

use crate::accounts::profile_dir;
use crate::later::Put;
use crate::memory::mangle_project_dir;
use crate::state::AgentState;
use crate::{Agent, Key, PulseInfo, Status, is_session_id};

/// A pane's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub agent: Agent,
    pub id: String,
}

impl Thread {
    /// `None` for an id without a session id's shape ([`is_session_id`]): it came off a pty or out
    /// of a file, and it ends up typed into a shell.
    pub fn new(agent: Agent, id: &str) -> Option<Thread> {
        is_session_id(id).then(|| Thread { agent, id: id.to_owned() })
    }

    /// The one a leaf recorded, its agent by the catalog's id.
    pub fn recorded(agent: &str, id: &str) -> Option<Thread> {
        Thread::new(Agent::from_name(agent)?, id)
    }
}

/// The conversation a pane is in after one status. It follows whether the agent is still IN the
/// pane; whether one that is not goes on at the pane's next start is [`says_over`]'s:
/// - a status that carries a valid sid is a live session (`ready` from SessionStart included);
/// - key `idle` is its end, as are the shell's exit and no status at all (a restart);
/// - an SSH pane is never in one, whatever its PTY claims;
/// - another agent's status (#283): the one before left the pane; not Codex for a program's own
///   report (OSC 7501), which names nobody and may be Codex's: whether that ended is seen
///   elsewhere, and the report's error is a failed turn's;
/// - anything else (a line without a sid) keeps what was there.
pub fn next_agent_session(
    prev: Option<&Thread>,
    info: Option<&PulseInfo>,
    ssh: bool,
) -> Option<Thread> {
    let unnamed = info.is_some_and(|i| i.agent == Agent::Program);
    let live = |i: &&PulseInfo| (i.status != Status::Exited || unnamed) && i.key != Some(Key::Idle);
    let info = info.filter(|i| !ssh && live(i))?;
    let named = info.sid.as_deref().and_then(|sid| Thread::new(info.agent, sid));
    let stays = |t: &&Thread| t.agent == info.agent || (unnamed && t.agent == Agent::Codex);
    named.or_else(|| prev.filter(stays).cloned())
}

/// Whether `info` is the word of the agent of `thread` that this session of its is over: the user
/// quit it, or began another one. Only that ends a conversation for good. An agent that crashed or
/// was ended by force says nothing, and its conversation goes on where the pane starts again. A
/// program's report names nobody: it is that of the agent in the pane.
pub fn says_over(info: &PulseInfo, thread: &Thread) -> bool {
    let named = info.sid.as_ref().is_none_or(|sid| *sid == thread.id);
    let its = info.agent == Agent::Program || info.agent == thread.agent && named;
    info.key == Some(Key::Idle) && !info.unsaid && its
}

/// What may stand in an agent's start line for a resume to be appended to it.
struct Line {
    /// Flags that mean the user's own command already picks a conversation, begins one with a
    /// message (or is not an interactive one at all): a resume appended there would contradict it.
    /// `--x=y` is compared by the part before `=`. Wider than needed on purpose: an extra entry
    /// only means a plain start where a resume could have been, never the other way round. So is
    /// `--`, after which the resume would be prompt text, not an option.
    never: &'static [&'static str],
    /// Any word without a dash that no flag takes is a message, a folder or a command of its own.
    values: Values,
}

/// Which flags take the words behind them.
enum Values {
    /// These, one word each. A flag missing here means a plain start.
    Only(&'static [&'static str]),
    /// Every flag one word, one that is not known here too, but `none` of these and `many` as many
    /// as follow.
    AllBut { none: &'static [&'static str], many: &'static [&'static str] },
}

/// What the flag before a word takes of it.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    Nothing,
    /// One word, if there is one.
    One,
    Many,
    /// One word, which has to come.
    Must,
}

impl Values {
    fn of(&self, flag: &str) -> Takes {
        match self {
            Values::Only(valued) if valued.contains(&flag) => Takes::Must,
            Values::Only(_) => Takes::Nothing,
            Values::AllBut { none, .. } if none.contains(&flag) => Takes::Nothing,
            Values::AllBut { many, .. } if many.contains(&flag) => Takes::Many,
            Values::AllBut { .. } => Takes::One,
        }
    }
}

const CLAUDE_LINE: Line = Line {
    never: &[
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
    ],
    values: Values::AllBut {
        none: &[
            "--allow-dangerously-skip-permissions",
            "--ax-screen-reader",
            "--background",
            "--bare",
            "--bg",
            "--brief",
            "--chrome",
            "--dangerously-skip-permissions",
            "--desktop",
            "--disable-slash-commands",
            "--exclude-dynamic-system-prompt-sections",
            "--ide",
            "--no-chrome",
            "--restricted",
            "--safe-mode",
            "--strict-mcp-config",
            "--tmux",
            "--verbose",
        ],
        many: &[
            "--add-dir",
            "--allowedTools",
            "--allowed-tools",
            "--betas",
            "--disallowedTools",
            "--disallowed-tools",
            "--file",
            "--mcp-config",
            "--tools",
        ],
    },
};

/// `-i` takes any number of words: it would take `resume` for a picture.
const CODEX_LINE: Line = Line {
    never: &["--", "--last", "-i", "--image"],
    values: Values::Only(&[
        "-m",
        "--model",
        "-c",
        "--config",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-a",
        "--ask-for-approval",
        "-C",
        "--cd",
        "--add-dir",
        "--enable",
        "--disable",
    ]),
};

const OPENCODE_LINE: Line = Line {
    never: &["--", "-s", "--session", "-c", "--continue", "--fork", "--prompt"],
    values: Values::Only(&["-m", "--model", "--agent", "--port", "--hostname", "--log-level"]),
};

/// The rules for the agents whose conversations a pane remembers.
fn line_of(def: &AgentDef) -> Option<&'static Line> {
    match def.id {
        "claude" => Some(&CLAUDE_LINE),
        "codex" => Some(&CODEX_LINE),
        "opencode" => Some(&OPENCODE_LINE),
        _ => None,
    }
}

/// What an argument of that line may consist of for a resume to be appended to it
/// (`^[\w@+=:,./-]+$`). No quote, no `;`, `&`, `|`, `<`, `>`, `$`, `%`, `^`, `(`, backtick or
/// anything else a shell acts on: appended after `claude a && b`, the resume would land on `b`.
fn plain_word(w: &str) -> bool {
    !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@+=:,./-".contains(&b))
}

/// Whether a pane that types `lines` ends up in a new conversation of `def`'s.
pub fn starts_agent(def: &AgentDef, lines: &[String]) -> bool {
    lines.last().is_some_and(|line| resumable(def, line))
}

/// Whether `line` starts the agent `def` interactively in a way a resume can be appended to.
/// Words as JavaScript's `split(/\s+/)` takes them (`js_space`).
fn resumable(def: &AgentDef, line: &str) -> bool {
    let Some(rules) = line_of(def) else { return false };
    let mut words = line.split(js_space).filter(|w| !w.is_empty());
    if !words.next().is_some_and(|w| def.commands.contains(&w)) {
        return false;
    }
    let mut takes = Takes::Nothing;
    for word in words {
        if !plain_word(word) {
            return false;
        }
        if takes == Takes::Must || !word.starts_with('-') {
            match takes {
                // `claude fix` begins a NEW conversation with that prompt.
                Takes::Nothing => return false,
                Takes::Many => {}
                Takes::One | Takes::Must => takes = Takes::Nothing,
            }
            continue;
        }
        let (flag, own) = word.split_once('=').map_or((word, false), |(flag, _)| (flag, true));
        if rules.never.contains(&flag) {
            return false;
        }
        takes = if own { Takes::Nothing } else { rules.values.of(flag) };
    }
    takes != Takes::Must
}

/// The words after the command that go on with conversation `id`: `--resume <id>`, `resume <id>`.
fn resume_words(def: &AgentDef, id: &str) -> Option<String> {
    match def.resume {
        Resume::Flag(word) | Resume::Word(word) => Some(format!("{word} {id}")),
        Resume::Joined(flag) => Some(format!("{flag}{id}")),
        Resume::None => None,
    }
}

/// What an agent hears when it goes on with a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Say {
    /// Nothing: it shows the conversation and waits for the user.
    Nothing,
    /// [`GO_ON`]: its turn was cut off, and it would wait.
    Continue,
}

const GO_ON: &str = "Continue where you left off.";

/// The words that hand `def` its first message `say`, a space before them.
fn said(def: &AgentDef, say: Say) -> String {
    match say {
        Say::Nothing => String::new(),
        Say::Continue => def.prompt.with(GO_ON).unwrap_or_default(),
    }
}

/// The lines a pane types to go on with `def`'s conversation `sid` where another start of the same
/// pane was in it: [`resume_lines`], and the agent alone for a pane whose own line it cannot join.
/// The agent did run there, and what else the pane starts (`npm run dev`) must not run twice.
pub fn move_lines(def: &AgentDef, lines: &[String], sid: &str, say: Say) -> Option<Vec<String>> {
    resume_lines(def, lines, sid, say).or_else(|| resume_lines(def, &[], sid, say))
}

/// The lines a restored pane types to go on with `def`'s conversation `sid`, the ONE place the
/// resume line is built, or `None` to type the pane's own lines unchanged:
/// - no lines: `claude --resume <sid>`, `codex resume <sid>`, `opencode --session <sid>`;
/// - the LAST line starts that agent interactively and picks no conversation of its own: that line
///   gets the same words appended, so it is the one agent;
/// - anything else: `None`. A pane whose start command is `npm run dev` must not get `claude`
///   typed after it: the program in front would read it as its input.
///
/// `say` goes behind them.
///
/// `sid` is checked HERE again, right before it becomes part of a command line: it came off a PTY
/// or out of a file, and through the config file. The charset is `[A-Za-z0-9_-]` with no leading
/// `-`, so no shell can split, expand or redirect it and the agent cannot read it as an option.
pub fn resume_lines(def: &AgentDef, lines: &[String], sid: &str, say: Say) -> Option<Vec<String>> {
    let words = resume_words(def, sid).filter(|_| is_session_id(sid) && line_of(def).is_some())?;
    let words = words + &said(def, say);
    let Some((last, before)) = lines.split_last() else {
        return Some(vec![format!("{} {words}", def.commands[0])]);
    };
    if !resumable(def, last) {
        return None;
    }
    let mut out = before.to_vec();
    out.push(format!("{last} {words}"));
    Some(out)
}

/// Whether a leaf is an SSH pane: its `ssh` is truthy, as JavaScript reads `tree.ssh ? … : …`.
fn is_ssh(leaf: &Value) -> bool {
    leaf.get("ssh").is_some_and(js_truthy)
}

/// `tree` with every leaf's conversation set from `session_of(leaf id)`, Claude Code's as
/// `agentSession`, any other agent's as `agentThread`: an older version reads only the first, and
/// would hand a foreign id to `claude --resume`. The session snapshot (`lastLayout`) is the only
/// tree that may carry one. A leaf whose answer is not a valid id, and every SSH leaf, carries none
/// (an old value is removed, never kept).
pub fn with_agent_sessions(tree: &Value, session_of: &impl Fn(&str) -> Option<Thread>) -> Value {
    let mut out = tree.clone();
    if tree.get("type").and_then(Value::as_str) == Some("split") {
        if let Some(children) = tree.get("children").and_then(Value::as_array) {
            out["children"] = children.iter().map(|c| with_agent_sessions(c, session_of)).collect();
        }
        return out;
    }
    let Some(leaf) = out.as_object_mut() else { return out };
    leaf.shift_remove("agentSession");
    leaf.shift_remove("agentThread");
    if !is_ssh(tree) {
        let id = tree.get("id").and_then(Value::as_str).unwrap_or_default();
        match session_of(id).filter(|thread| is_session_id(&thread.id)) {
            Some(Thread { agent: Agent::Claude, id }) => {
                leaf.insert("agentSession".into(), id.into());
            }
            Some(Thread { agent, id }) => {
                leaf.insert("agentThread".into(), json!({"agent": agent.name(), "id": id}));
            }
            None => {}
        }
    }
    out
}

/// What the agent of a pane did when the app last ran, as the session records it on its leaf
/// (`agentState`): the state it was in, since when (ms since the epoch), whether the user had
/// seen that, what they put on it, and which version of its program it was. A terminal that ran on
/// meanwhile says its state again at the next start: only what is new since then is news.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeftState {
    pub state: AgentState,
    pub since: u64,
    pub seen: bool,
    pub put: Option<Put>,
    pub version: Option<Version>,
}

const LEFT_KEY: &str = "agentState";
const LEFT_WORDS: [(AgentState, &str); 3] = [
    (AgentState::Done, "done"),
    (AgentState::Working, "working"),
    (AgentState::NeedsYou, "needsYou"),
];
/// The app and what holds the terminal each time a state as they hear of it.
const LEFT_APART_MS: u64 = 2_000;

impl LeftState {
    fn to_json(self) -> Value {
        let word = LEFT_WORDS.iter().find(|(state, _)| *state == self.state).map(|(_, word)| word);
        let mut left = json!({"is": word, "since": self.since, "seen": self.seen});
        if let Some(put) = self.put {
            left["put"] = put.to_json();
        }
        if let Some(version) = self.version {
            left["version"] = json!(version.to_string());
        }
        left
    }

    fn from_json(v: &Value) -> Option<Self> {
        let word = v.get("is")?.as_str()?;
        let (state, _) = *LEFT_WORDS.iter().find(|(_, one)| *one == word)?;
        let put = v.get("put").and_then(Put::from_json);
        let version = v.get("version").and_then(Value::as_str).and_then(Version::parse);
        let since = v.get("since")?.as_u64()?;
        Some(LeftState { state, since, seen: v["seen"] == true, put, version })
    }

    /// Whether an agent that is in `state` now has been so since then. `since`: when that began, if
    /// anybody but this knows.
    pub fn is_still(&self, state: Option<AgentState>, since: Option<u64>) -> bool {
        let apart = since.map_or(0, |since| since.abs_diff(self.since));
        state == Some(self.state) && apart <= LEFT_APART_MS
    }
}

/// `tree` with what each leaf's agent does now, from `left_of(leaf id)`, as [`with_agent_sessions`]
/// sets the conversations.
pub fn with_left_states(tree: &Value, left_of: &impl Fn(&str) -> Option<LeftState>) -> Value {
    map_leaves(tree, &|leaf| {
        leaf.shift_remove(LEFT_KEY);
        let left = leaf.get("id").and_then(Value::as_str).and_then(left_of);
        if let Some(left) = left {
            leaf.insert(LEFT_KEY.into(), left.to_json());
        }
    })
}

/// What the agents did in the session `layout` records (`lastLayout`), by pane.
pub fn left_states(layout: Option<&Value>) -> HashMap<PaneId, LeftState> {
    let tabs = layout.and_then(|layout| layout.get("tabs")?.as_array());
    let leaves = tabs.into_iter().flatten().filter_map(|tab| tab.get("tree")).flat_map(all_leaves);
    let left = leaves.filter_map(|leaf| {
        let pane = pane_of(leaf.get("id")?.as_str()?)?;
        Some((pane, LeftState::from_json(leaf.get(LEFT_KEY)?)?))
    });
    left.collect()
}

/// The user's "Resume agent sessions". ABSENT MEANS ON: only an explicit `false` turns it off.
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
    /// Trunkr's folder in the user's home, under which a login account keeps its profile.
    pub trunkr_home: &'a Path,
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
    fn profile_root(&self, account: Option<&str>) -> Option<PathBuf> {
        let entry = match account {
            Some(id) if !is_safe_id(id) => return None,
            Some(id) => Some(self.accounts.iter().find(|a| a["id"].as_str() == Some(id))?),
            None => None,
        };
        profile_root(entry, self.trunkr_home, self.system_dir)
    }
}

/// The folder Claude Code runs with under `account` (its entry in the config): a login account's
/// own, else (an API-key account, or none) System's, `system_dir`.
pub(crate) fn profile_root(
    account: Option<&Value>,
    trunkr_home: &Path,
    system_dir: &Path,
) -> Option<PathBuf> {
    match account.filter(|account| account["kind"] == "login") {
        Some(account) => profile_dir(trunkr_home, account["id"].as_str()?),
        None => Some(system_dir.to_path_buf()),
    }
}

/// Whether Claude Code will find session `sid` for a pane under `account` in `cwd`:
/// `<profile>/projects/<mangled spawn folder>/<sid>.jsonl` is a regular file younger than
/// [`MAX_TRANSCRIPT_AGE`]. A mismatch can only mean "not found", which is a plain start, never a
/// wrong session: the id itself is what is looked for.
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
    let spawn = resolve_spawn_cwd(Some(Path::new(cwd)), Path::is_dir, check.home);
    !cwd.is_empty() && kept_for(sid, account, &spawn.to_string_lossy(), check)
}

/// Whether Claude Code keeps session `sid` under the name of `folder`, which may be gone.
pub fn kept_for(sid: &str, account: Option<&str>, folder: &str, check: &TranscriptCheck) -> bool {
    if !is_session_id(sid) {
        return false;
    }
    let Some(root) = check.profile_root(account) else { return false };
    let project = mangle_project_dir(folder);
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
