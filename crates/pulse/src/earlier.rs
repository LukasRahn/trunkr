//! Earlier conversations: what Claude Code and Codex keep of theirs on this computer, in the folder of
//! each account, as a list to go on from. [`logs`] finds the files, the newest first, and [`read`] says
//! of one what it is about, where it was and when; both only look at the ends of a file, as one can
//! hold many megabytes. [`last_words`] is a look into one, [`mentions`] whether something was said in it.
//!
//! The files are the agents' own: they are listed and read, never written. What stands in them is text
//! from outside. A name off the disk is compared with what an id looks like and never built from one,
//! and a link is not followed.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::agent_session::Thread;
use crate::handoff::takes_over;
use crate::memory::{extract_cwd, mangle_project_dir};
use crate::{Agent, codex, is_session_id, limits};

/// How much of a file's start and end is read to say what it is about.
const HEAD: u64 = 64 * 1024;
const TAIL: u64 = 128 * 1024;
/// How far its start is read until something is said, where it has no title: a picture in the first
/// message is one long row.
const HEAD_MOST: u64 = 4 * 1024 * 1024;
/// How far back its last words are looked for.
const WORDS_MOST: u64 = 8 * 1024 * 1024;
/// How much of its end is searched.
const SEARCH_MOST: u64 = 64 * 1024 * 1024;
const TITLE_CHARS: usize = 160;
pub(crate) const WORDS_CHARS: usize = 3000;
/// What of the text round a find is shown.
const BEFORE: usize = 30;
const AFTER: usize = 120;

/// Where an account's agent keeps its conversations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    pub agent: Agent,
    /// Its id in the config; `None`: the login of this computer.
    pub account: Option<String>,
    pub folder: PathBuf,
}

/// The file of a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    pub thread: Thread,
    pub account: Option<String>,
    pub file: PathBuf,
    size: u64,
    written: SystemTime,
    /// What the user called it, where that stands in a file of its own.
    named: Option<String>,
}

impl Log {
    /// Whether nothing was written since `other` was looked at.
    pub fn same(&self, other: &Log) -> bool {
        self == other
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn written_ms(&self) -> u64 {
        self.written.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
    }
}

/// What a conversation is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Talk {
    pub log: Log,
    pub title: String,
    /// Where its agent has to start to go on with it. It may be gone.
    pub folder: String,
    pub branch: Option<String>,
    /// What the user said last, on one line: for the search.
    pub asked: String,
    /// When something was last said or done in it (ms since the epoch).
    pub at: u64,
}

/// The conversations of `homes`, the newest first, each once: one that went from one account to
/// another lies in both, and goes on where it was written last. `near`: only those that may be of one
/// of these folders, as far as a file's place tells. Touches the disk: never on the UI's thread.
pub fn logs(homes: &[Home], near: Option<&[String]>) -> Vec<Log> {
    let mut all = Vec::new();
    let mut seen = HashSet::new();
    for home in homes {
        // A key of Claude Code's runs with the folder of this computer's login.
        if seen.insert((home.agent.name(), &home.folder)) {
            match home.agent {
                Agent::Claude => claude_logs(home, near, &mut all),
                Agent::Codex => codex_logs(home, &mut all),
                Agent::OpenCode | Agent::Program => {}
            }
        }
    }
    all.sort_by_key(|log| std::cmp::Reverse(log.written));
    let mut seen = HashSet::new();
    all.retain(|log| seen.insert((log.thread.agent.name(), log.thread.id.clone())));
    all
}

fn log(home: &Home, id: &str, file: PathBuf, named: Option<String>) -> Option<Log> {
    // Not the listing's: Windows has it only once the file is closed.
    let meta = fs::metadata(&file).ok()?;
    Some(Log {
        thread: Thread::new(home.agent, id)?,
        account: home.account.clone(),
        file,
        size: meta.len(),
        written: meta.modified().ok()?,
        named,
    })
}

fn claude_logs(home: &Home, near: Option<&[String]>, all: &mut Vec<Log>) {
    let fold = |name: String| if cfg!(windows) { name.to_ascii_lowercase() } else { name };
    let near: Option<Vec<String>> =
        near.map(|folders| folders.iter().map(|f| fold(mangle_project_dir(f))).collect());
    // `C:\shop` and all below it: `C--shop`, `C--shop-web`. `C:\shop-old` looks alike, and its
    // conversations say that they are not.
    let may = |project: &str| {
        let project = fold(project.to_owned());
        near.as_ref().is_none_or(|near| {
            near.iter().any(|name| {
                project
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
        })
    };
    for (project, dir) in listed(&home.folder.join("projects"), true) {
        if !may(&project) {
            continue;
        }
        for (name, file) in listed(&dir, false) {
            let id = name.strip_suffix(".jsonl").filter(|id| is_session_id(id));
            all.extend(id.and_then(|id| log(home, id, file, None)));
        }
    }
}

/// The folders or the plain files in `dir`, no link.
fn listed(dir: &Path, folders: bool) -> impl Iterator<Item = (String, PathBuf)> {
    let kind = move |kind: fs::FileType| if folders { kind.is_dir() } else { kind.is_file() };
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(move |e| e.file_type().is_ok_and(kind))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
}

fn codex_logs(home: &Home, all: &mut Vec<Log>) {
    let names = codex::given_titles(&home.folder);
    let mut seen = HashSet::new();
    let _ = codex::rollouts(
        &home.folder.join(codex::SESSIONS),
        codex::DATE_FOLDERS,
        &mut |file, id| {
            // Of its parts the newest. One that Codex has pressed is long over.
            if file.extension().is_some_and(|ext| ext == "jsonl") && seen.insert(id.to_owned()) {
                all.extend(log(home, id, file.to_path_buf(), names.get(id).cloned()));
            }
            ControlFlow::Continue(())
        },
    );
}

/// What the conversation in `log` is about; `None` for one in which nobody said anything, and for a
/// program's own. Reads the disk.
pub fn read(log: &Log) -> Option<Talk> {
    match log.thread.agent {
        Agent::Claude => read_claude(log),
        Agent::Codex => read_codex(log),
        Agent::OpenCode | Agent::Program => None,
    }
}

fn read_claude(log: &Log) -> Option<Talk> {
    let head = part(&log.file, 0, HEAD).ok()?;
    let tail = match log.size > HEAD {
        true => part(&log.file, log.size.saturating_sub(TAIL), TAIL).ok()?,
        false => head.clone(),
    };
    let field = |row: Value, key: &str| line(row[key].as_str()?);
    let last = |kind: &str, key: &str| {
        let word = format!("\"{kind}\"");
        let rows = limits::rows(&tail, &word).filter(|row| row["type"] == kind);
        rows.filter_map(|row| field(row, key)).next()
    };
    let named = last("custom-title", "customTitle").or_else(|| last("ai-title", "aiTitle"));
    let asked = last("last-prompt", "lastPrompt").filter(|words| said_by_user(words).is_some());
    let first = first_said(&head).or_else(|| {
        let more = named.is_none() && asked.is_none() && log.size > HEAD;
        first_said(&part(&log.file, 0, HEAD_MOST).ok().filter(|_| more)?)
    });
    let title = named.or_else(|| first.clone()).or_else(|| asked.clone())?;
    let at = limits::rows(&tail, "\"timestamp\"").find_map(|row| limits::time_of(&row));
    let branch = limits::rows(&tail, "\"gitBranch\"").find_map(|row| field(row, "gitBranch"));
    Some(Talk {
        title,
        folder: claude_folder(log, &head, &tail)?,
        // It names no branch there.
        branch: branch.filter(|branch| branch != "HEAD"),
        asked: asked.or(first).unwrap_or_default(),
        at: at.map_or_else(|| log.written_ms(), |at| at as u64),
        log: log.clone(),
    })
}

/// The folder conversation `log` was started in, which the one it lies in is named after. An agent
/// that went elsewhere since names that in its later rows.
fn claude_folder(log: &Log, head: &[u8], tail: &[u8]) -> Option<String> {
    let project = log.file.parent()?.file_name()?.to_string_lossy();
    let is_it = |folder: &String| {
        let name = mangle_project_dir(folder);
        if cfg!(windows) { name.eq_ignore_ascii_case(&project) } else { name == project }
    };
    let (head, tail) = (String::from_utf8_lossy(head), String::from_utf8_lossy(tail));
    let named = |text: &str| -> Vec<String> {
        text.match_indices("\"cwd\"").filter_map(|(i, _)| extract_cwd(&text[i..])).collect()
    };
    let first = named(&head);
    let hit = first.iter().find(|folder| is_it(folder)).cloned();
    hit.or_else(|| named(&tail).into_iter().find(is_it)).or_else(|| first.into_iter().next())
}

/// The first thing the user said in `text`, on one line. A single word ("hi", "continue") names no
/// work, nor does what Trunkr says to one that takes over: those count only where nothing else is.
fn first_said(text: &[u8]) -> Option<String> {
    let has = |row: &&[u8]| has_word(row, b"\"user\"");
    let mut short = None;
    for row in text.split(|&b| b == b'\n').filter(has) {
        let said = serde_json::from_slice(row).ok().as_ref().and_then(claude_said);
        let Some(said) = said.filter(|said| said.mine).and_then(|said| line(&said.text)) else {
            continue;
        };
        if said.split_whitespace().nth(1).is_some() && !takes_over(&said) {
            return Some(said);
        }
        short.get_or_insert(said);
    }
    short
}

fn read_codex(log: &Log) -> Option<Talk> {
    let first = codex::first_row(&log.file)?;
    let meta = &first["payload"];
    if !codex::in_a_pane(meta) || meta["id"].as_str().is_some_and(|id| id != log.thread.id) {
        return None;
    }
    let tail = part(&log.file, log.size.saturating_sub(TAIL), TAIL).ok()?;
    let asked = limits::rows(&tail, "\"user_message\"").find_map(|row| {
        let said = codex_said(&row).filter(|said| said.mine)?;
        line(&said.text)
    });
    let title = log.named.clone().or_else(|| codex::first_asked(&log.file));
    let title = title.or_else(|| asked.clone())?;
    let went_on = limits::rows(&tail, "\"turn_context\"")
        .find(|row| row["type"] == "turn_context")
        .and_then(|row| Some(row["payload"]["cwd"].as_str()?.to_owned()));
    let folder = went_on.or_else(|| Some(meta["cwd"].as_str()?.to_owned()))?;
    let at = limits::rows(&tail, "\"timestamp\"").find_map(|row| limits::time_of(&row));
    Some(Talk {
        title: short(title.trim(), TITLE_CHARS),
        folder: folder.strip_prefix(r"\\?\").unwrap_or(&folder).to_owned(),
        branch: meta.pointer("/git/branch").and_then(Value::as_str).and_then(line),
        asked: asked.unwrap_or_default(),
        at: at.map_or_else(|| log.written_ms(), |at| at as u64),
        log: log.clone(),
    })
}

/// Something that was said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// By the user, and not by the agent.
    pub mine: bool,
    pub text: String,
}

/// What was said last in the conversation in `file`: by the user, and what the agent said to that.
/// Reads the disk.
pub fn last_words(agent: Agent, file: &Path) -> io::Result<Vec<Said>> {
    let size = fs::metadata(file)?.len();
    let mut span = TAIL;
    loop {
        let text = part(file, size.saturating_sub(span), span)?;
        let mut answer = None;
        for row in text.rsplit(|&b| b == b'\n') {
            let Some(mut said) = said_in(agent, row) else { continue };
            said.text = short(said.text.trim(), WORDS_CHARS);
            if said.mine {
                return Ok([Some(said), answer].into_iter().flatten().collect());
            }
            answer.get_or_insert(said);
        }
        if span >= size.min(WORDS_MOST) {
            return Ok(answer.into_iter().collect());
        }
        span *= 8;
    }
}

/// What `row` of a conversation's file says, if it is a message.
fn said_in(agent: Agent, row: &[u8]) -> Option<Said> {
    let words: [&[u8]; 2] = match agent {
        Agent::Codex => [b"\"user_message\"", b"\"agent_message\""],
        _ => [b"\"user\"", b"\"assistant\""],
    };
    if !words.iter().any(|word| has_word(row, word)) {
        return None;
    }
    let row: Value = serde_json::from_slice(row).ok()?;
    let said = if agent == Agent::Codex { codex_said(&row) } else { claude_said(&row) }?;
    if said.text.trim().is_empty() || said.mine && takes_over(said.text.trim()) {
        return None;
    }
    Some(said)
}

fn codex_said(row: &Value) -> Option<Said> {
    let says = &row["payload"];
    let mine = match says["type"].as_str().filter(|_| row["type"] == "event_msg")? {
        "user_message" => true,
        "agent_message" => false,
        _ => return None,
    };
    Some(Said { mine, text: says["message"].as_str()?.to_owned() })
}

fn claude_said(row: &Value) -> Option<Said> {
    let mine = match row["type"].as_str()? {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    // A subagent's, a line of the program's, a summary of what was before, what went wrong.
    let own = ["isSidechain", "isMeta", "isCompactSummary", "isApiErrorMessage"];
    if own.iter().any(|key| row[key] == true) {
        return None;
    }
    let text = match &row["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let texts = parts.iter().filter(|part| part["type"] == "text");
            texts.filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n\n")
        }
        _ => return None,
    };
    let text = if mine { said_by_user(&text)? } else { text };
    (!text.trim().is_empty()).then_some(Said { mine, text })
}

/// What the user said in a row of theirs; `None` for what the program wrote in their name.
pub fn said_by_user(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(name) = between(text, "<command-name>", "</command-name>") {
        let args = between(text, "<command-args>", "</command-args>").unwrap_or("");
        let name = name.trim().trim_start_matches('/');
        return Some(format!("/{name} {}", args.trim()).trim_end().to_owned());
    }
    if let Some(line) = between(text, "<bash-input>", "</bash-input>") {
        return Some(format!("!{}", line.trim()));
    }
    const ITS_OWN: [&str; 9] = [
        "<task-notification",
        "<system-reminder",
        "<local-command",
        "<bash-stdout",
        "<bash-stderr",
        "<command-message",
        "[Request interrupted",
        "Caveat: The messages below",
        "This session is being continued from a previous conversation",
    ];
    (!text.is_empty() && !ITS_OWN.iter().any(|p| text.starts_with(p))).then(|| text.to_owned())
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    // Only at the start: words that quote such a line are words.
    let head = text.starts_with("<command-") || text.starts_with("<bash-input");
    let from = text.find(open).filter(|_| head)? + open.len();
    text[from..].find(close).map(|n| &text[from..from + n])
}

/// What is looked for in conversations, whatever its case.
#[derive(Clone, Debug)]
pub struct Needle {
    /// Lower case.
    text: String,
    /// The longest part of it that stands in a file as it is typed, for the first quick look.
    plain: Vec<u8>,
    /// How far that look may go on by the byte it sees last.
    skip: [usize; 256],
}

impl Needle {
    /// `None`: too short to say anything.
    pub fn new(text: &str) -> Option<Needle> {
        let text = text.trim().to_lowercase();
        let plain =
            text.split(|c: char| !c.is_ascii() || c.is_ascii_control() || "\"\\/".contains(c));
        let plain = plain.max_by_key(|part| part.len())?.as_bytes().to_vec();
        if text.chars().count() < 3 || plain.is_empty() {
            return None;
        }
        let mut skip = [plain.len(); 256];
        for (i, &b) in plain.iter().enumerate().take(plain.len() - 1) {
            for b in [b, b.to_ascii_uppercase()] {
                skip[usize::from(b)] = plain.len() - 1 - i;
            }
        }
        Some(Needle { text, plain, skip })
    }

    fn may_be_in(&self, row: &[u8]) -> bool {
        let long = self.plain.len();
        let mut at = 0;
        while let Some(part) = row.get(at..at + long) {
            if part.eq_ignore_ascii_case(&self.plain) {
                return true;
            }
            at += self.skip[usize::from(part[long - 1])];
        }
        false
    }
}

/// The newest place where `needle` was said in the conversation in `log`, with some words round it.
/// Reads the disk, up to [`SEARCH_MOST`] of it.
pub fn mentions(log: &Log, needle: &Needle) -> Option<String> {
    let mut file = File::open(&log.file).ok()?;
    file.seek(SeekFrom::Start(log.size.saturating_sub(SEARCH_MOST))).ok()?;
    let mut rows = BufReader::with_capacity(256 * 1024, file);
    let (mut row, mut hit) = (Vec::new(), None);
    loop {
        row.clear();
        if rows.read_until(b'\n', &mut row).ok()? == 0 {
            return hit;
        }
        if needle.may_be_in(&row)
            && let Some(said) = said_in(log.thread.agent, &row)
            && let Some(found) = round(&said.text, &needle.text)
        {
            hit = Some(found);
        }
    }
}

/// The words round `needle` (lower case) in `text`, on one line.
fn round(text: &str, needle: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = text.to_lowercase();
    let at = lower.find(needle)?;
    // Some letters are longer in lower case: the place is off by those, no more.
    let mut from = at.saturating_sub(BEFORE).min(text.len());
    while !text.is_char_boundary(from) {
        from -= 1;
    }
    // From the start of a word.
    if from > 0 {
        from += text[from..].find(' ').filter(|n| from + n < at).map_or(0, |n| n + 1);
    }
    let head = if from > 0 { "\u{2026}" } else { "" };
    Some(format!("{head}{}", short(&text[from..], BEFORE + needle.len() + AFTER)))
}

/// Up to `most` bytes of `file` from `from` on; the row that is cut off there reads as none.
fn part(file: &Path, from: u64, most: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(file)?;
    file.seek(SeekFrom::Start(from))?;
    let mut text = Vec::new();
    file.take(most).read_to_end(&mut text)?;
    Ok(text)
}

fn has_word(row: &[u8], word: &[u8]) -> bool {
    row.windows(word.len()).any(|part| part == word)
}

/// The first line of `text` that says anything, as a title.
pub(crate) fn line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    Some(short(&line, TITLE_CHARS)).filter(|line| !line.is_empty())
}

/// `text`, or its first `most` characters and `…`.
pub(crate) fn short(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}\u{2026}", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// What was read of the conversations, by their file: nothing is read twice that did not change.
#[derive(Default)]
pub struct Known(HashMap<PathBuf, (Log, Option<Talk>)>);

impl Known {
    /// What is known of `log`; `None`: it is still to be read.
    pub fn get(&self, log: &Log) -> Option<Option<Talk>> {
        self.0.get(&log.file).filter(|(was, _)| was.same(log)).map(|(_, talk)| talk.clone())
    }

    pub fn put(&mut self, log: Log, talk: Option<Talk>) {
        self.0.insert(log.file.clone(), (log, talk));
    }
}

#[cfg(test)]
mod tests;
