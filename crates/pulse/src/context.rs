//! How full the context window of ONE Claude Code session is (Electron #1227), for `Ctx 232.3K`
//! in its pane's header. Ported from Electron's
//! `shared/context-fill.ts` (what a transcript line says, which window a count proves, what the
//! header shows), `main/context-reader.ts` (finding and reading the transcript) and
//! `shared/context-schedule.ts` (when a pane reads). Claude Code only: Codex writes another file.
//!
//! The rules of the reading:
//! - Transcripts are large (one of 114 MB was measured), and a read runs at every turn end of
//!   every agent pane. So a file is never read whole: only its END, backwards in chunks, up to a
//!   hard byte cap. Not [`crate::usage`], which reads every transcript whole for the 30-day total.
//! - The session id is UNTRUSTED: it reached the pane over its PTY, where any program can write a
//!   Pulse line. It is shape-checked again here ([`is_session_id`]), no path is built from it, and
//!   it is only COMPARED with names read off disk; the path that is opened is made of those names.
//! - Nothing found is no reading, never a guess, and nothing here panics on what it reads.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use manifold_config::format::parse_overflow_as_array;
use manifold_core::claude_models::{ReadoutLevel, label_for_model};
use manifold_core::token_format::{format_tokens, group_thousands};
use serde_json::{Map, Value};

use crate::{Key, PulseInfo, Status, clamp_model, is_session_id};

/// What a read found: small, plain, and never a guess.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextReading {
    /// Tokens the session's last request put into the context window.
    pub tokens: u64,
    /// The model that answered it, as the transcript names it. `None` on a compaction reading.
    pub model: Option<String>,
    /// The count is what a compaction left, and nothing has been answered since.
    pub compacted: bool,
}

/// What a line that decides says (`ContextVerdict`): a reading, or that there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Reading(ContextReading),
    /// This line decides, and it decides that there is no reading (a compaction that does not
    /// say what it left: everything before it describes a window that no longer exists).
    Unknown,
}

// The API-error placeholder Claude Code writes into the main chain: an assistant line with this
// model and an all-zero usage. Counted, it would put "Ctx 0" in the header of a full session.
const SYNTHETIC_MODEL: &str = "<synthetic>";

// One usage field. Missing counts as 0 (a response without cache activity has no such key);
// anything else that is not a finite number >= 0 drops the line (`None`). An overflowing number
// (Infinity in JavaScript) reads as `[]` (`parse_overflow_as_array`), so it drops the line too.
fn count(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && *x >= 0.0),
        Some(_) => None,
    }
}

// `Math.round` of a count: every count here is finite and >= 0, where Rust's rounding is the
// same. A sum beyond u64 saturates.
fn whole(x: f64) -> u64 {
    x.round() as u64
}

// A main-chain assistant line: what the request READ is what sat in the window. Output tokens are
// not part of it (they join the context with the NEXT request).
fn from_assistant(o: &Map<String, Value>) -> Option<Verdict> {
    let message = o.get("message")?.as_object()?;
    if message.get("model").and_then(Value::as_str) == Some(SYNTHETIC_MODEL) {
        return None;
    }
    let u = message.get("usage")?.as_object()?;
    let tokens = count(u.get("input_tokens"))?
        + count(u.get("cache_read_input_tokens"))?
        + count(u.get("cache_creation_input_tokens"))?;
    let model = clamp_model(message.get("model").unwrap_or(&Value::Null));
    let model = (!model.is_empty()).then_some(model);
    Some(Verdict::Reading(ContextReading { tokens: whole(tokens), model, compacted: false }))
}

// A compaction marker ends the walk either way: with what it left (`postTokens`), or with no
// reading when that is missing. Never `preTokens`: that is the fill the compaction got rid of.
fn from_boundary(o: &Map<String, Value>) -> Verdict {
    let meta = o.get("compactMetadata").and_then(Value::as_object);
    let post = meta.and_then(|m| m.get("postTokens")).and_then(Value::as_f64);
    match post.filter(|p| p.is_finite() && *p >= 0.0) {
        Some(p) => {
            Verdict::Reading(ContextReading { tokens: whole(p), model: None, compacted: true })
        }
        None => Verdict::Unknown,
    }
}

/// What one line of a session transcript says about the context fill (`contextFromLine`), or
/// `None` when it says nothing and the line before it decides. A line that is not JSON (the
/// half-written last line of a file Claude Code is appending to) says nothing, and so does a
/// subagent's line (`isSidechain`): a subagent has a window of its own.
pub fn context_from_line(line: &str) -> Option<Verdict> {
    let parsed = parse_overflow_as_array(line).ok()?;
    let o = parsed.as_object()?;
    if o.get("isSidechain") == Some(&Value::Bool(true)) {
        return None;
    }
    let is = |key: &str, want: &str| o.get(key).and_then(Value::as_str) == Some(want);
    if is("type", "system") && is("subtype", "compact_boundary") {
        return Some(from_boundary(o));
    }
    if is("type", "assistant") { from_assistant(o) } else { None }
}

/// The window every model has at least.
pub const STANDARD_WINDOW: u64 = 200_000;
/// The one larger window Claude Code has today, and how the tooltip names it.
pub const LARGE_WINDOW: u64 = 1_000_000;
const LARGE_WINDOW_LABEL: &str = "1M";

/// The context window a token count PROVES (`contextWindow`), or `None` when it proves none.
///
/// Evidence only: the transcript's model names no `[1m]` (a session that reached 966,463 tokens
/// named plain `claude-opus-5`), and the model the pane knows is stale after a `/model` typed in
/// the terminal. The count is certain: more than 200,000 tokens cannot sit in a 200k window. The
/// assumption: the only window above 200k is the 1M one, so a count above 1M proves none either.
///
/// Not covered: a session on a 200k window never exceeds 200,000, which is exactly what a 1M
/// session below 200k looks like, so it never gets a percentage and never a tint. A 1M session
/// gets both in time: its thresholds lie above 200k.
pub fn context_window(tokens: u64) -> Option<u64> {
    (tokens > STANDARD_WINDOW && tokens <= LARGE_WINDOW).then_some(LARGE_WINDOW)
}

/// From this share of a proven window, in percent, the readout is amber.
pub const CONTEXT_WARN_PERCENT: u64 = 75;
/// From this share it is red.
pub const CONTEXT_CRITICAL_PERCENT: u64 = 90;

/// What the header shows for a reading: one short value, the rest in its tooltip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextReadout {
    /// `Ctx 232.3K`.
    pub text: String,
    /// One fact per line.
    pub title: String,
    pub level: ReadoutLevel,
}

/// The header's readout for a reading (`contextReadout`). The percentage and the tint appear only
/// with a proven window, and the percentage is rounded DOWN, so "75%" never stands there untinted.
/// Integer arithmetic throughout: 0.57 * 100 is 56.99999999999999 in floating point.
pub fn context_readout(r: &ContextReading) -> ContextReadout {
    let proven = context_window(r.tokens);
    let mut lines = vec![format!("Context: {} tokens", group_thousands(r.tokens))];
    if let Some(window) = proven {
        lines.push(format!("{}% of {LARGE_WINDOW_LABEL}", r.tokens * 100 / window));
    }
    if let Some(model) = r.model.as_deref().and_then(label_for_model) {
        lines.push(format!("Model: {model}"));
    }
    if r.compacted {
        lines.push("Just compacted".to_owned());
    }
    let level = match proven {
        Some(w) if r.tokens * 100 >= CONTEXT_CRITICAL_PERCENT * w => ReadoutLevel::Critical,
        Some(w) if r.tokens * 100 >= CONTEXT_WARN_PERCENT * w => ReadoutLevel::Warn,
        _ => ReadoutLevel::Normal,
    };
    ContextReadout {
        text: format!("Ctx {}", format_tokens(r.tokens as f64)),
        title: lines.join("\n"),
        level,
    }
}

/// How much of the file one read takes.
pub const TAIL_CHUNK_BYTES: u64 = 256 * 1024;
/// How far back from the end a read goes at most. The line that decides is normally among the
/// last few; the cap is for a tail that is one huge line (a tool result carrying an image) or a
/// file without any usable line.
pub const TAIL_CAP_BYTES: u64 = 4 * 1024 * 1024;

/// How a tail is read: the defaults above, smaller ones in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TailLimits {
    pub chunk: u64,
    pub cap: u64,
}

impl Default for TailLimits {
    fn default() -> Self {
        TailLimits { chunk: TAIL_CHUNK_BYTES, cap: TAIL_CAP_BYTES }
    }
}

// Checked on the raw bytes BEFORE a line is decoded and parsed: most lines are neither, and some
// are megabytes long. A quote inside a JSON string is written `\"`, so these match keys and values
// of the line's own structure, not text an agent happened to read.
const USAGE_HINT: &[u8] = b"\"usage\"";
const BOUNDARY_HINT: &[u8] = b"\"compact_boundary\"";

fn holds(line: &[u8], hint: &[u8]) -> bool {
    line.windows(hint.len()).any(|w| w == hint)
}

// What the whole lines in `region` say, the LAST line first: the first line that says anything
// decides. A line that is not JSON says nothing, which skips the half-written last line of a file
// Claude Code is appending to. Bytes that are not UTF-8 read as U+FFFD, as Node decodes them.
fn verdict_in(region: &[u8]) -> Option<Verdict> {
    region
        .rsplit(|&b| b == b'\n')
        .filter(|line| holds(line, USAGE_HINT) || holds(line, BOUNDARY_HINT))
        .find_map(|line| context_from_line(&String::from_utf8_lossy(line)))
}

// Splits what has been read so far at its first line break. Before it is the END of a line whose
// start lies further back in the file: not a line yet, so it is carried into the next chunk. After
// it are whole lines. At the start of the file nothing lies further back: all whole lines.
fn split_at_first_break(block: &[u8], at_file_start: bool) -> (&[u8], &[u8]) {
    if at_file_start {
        return (&[], block);
    }
    match block.iter().position(|&b| b == b'\n') {
        Some(brk) => (&block[..brk], &block[brk + 1..]),
        None => (block, &[]),
    }
}

// `length` bytes at `position`; short only when the file shrank underneath the read.
fn read_at(file: &mut File, position: u64, length: u64) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(position))?;
    let mut buf = Vec::with_capacity(length as usize);
    file.by_ref().take(length).read_to_end(&mut buf)?;
    Ok(buf)
}

fn scan_tail(file: &mut File, limits: TailLimits) -> std::io::Result<Option<ContextReading>> {
    let chunk = limits.chunk.max(1);
    let size = file.metadata()?.len();
    let floor = size.saturating_sub(limits.cap);
    let mut pos = size;
    let mut carry: Vec<u8> = Vec::new();
    while pos > floor {
        let length = chunk.min(pos - floor);
        pos -= length;
        let mut block = read_at(file, pos, length)?;
        block.extend_from_slice(&carry);
        let (partial, whole) = split_at_first_break(&block, pos == 0);
        match verdict_in(whole) {
            Some(Verdict::Reading(reading)) => return Ok(Some(reading)),
            Some(Verdict::Unknown) => return Ok(None),
            None => carry = partial.to_vec(),
        }
    }
    // The cap was reached (or the file is empty). What is still carried is a line cut off at the
    // cap: its start was never read, so it is dropped, not parsed.
    Ok(None)
}

/// The context reading at the end of a transcript (`readContextTail`): what its last main-chain
/// answer, or a compaction after it, says; `Ok(None)` when the file holds no reading inside the
/// cap (or failed while being read); `Err` when it could not be opened (gone, or never there).
pub fn read_context_tail(
    file: &Path,
    limits: TailLimits,
) -> std::io::Result<Option<ContextReading>> {
    let mut handle = File::open(file)?;
    Ok(scan_tail(&mut handle, limits).unwrap_or(None))
}

const TITLE_HINT: &[u8] = b"\"ai-title\"";

// The title a transcript line gives its session (`{"type":"ai-title","aiTitle":…}`), if it is one.
fn title_from_line(line: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(line).ok()?;
    let title = parsed.get("aiTitle").filter(|_| parsed["type"] == "ai-title")?.as_str()?.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// The title Claude Code gave the session last, from the last `span` bytes of its transcript
/// (#553); `None` when there is none in them. Claude Code writes the line again every few turns
/// (measured: every 40 KiB or so), so the end of the file has it once the session has one.
pub fn read_title_tail(file: &Path, span: u64) -> Option<String> {
    let mut handle = File::open(file).ok()?;
    let size = handle.metadata().ok()?.len();
    let length = span.min(size);
    let block = read_at(&mut handle, size - length, length).ok()?;
    let (_, whole) = split_at_first_break(&block, length == size);
    whole.rsplit(|&b| b == b'\n').filter(|l| holds(l, TITLE_HINT)).find_map(title_from_line)
}

// The entry of `dir` that IS the file named `wanted`, by equality with what the directory lists:
// the path handed back is made of the name read off disk. A folder or a link of that name is no
// match (a link's own type, as Electron's `Dirent.isFile`).
fn file_named(dir: &Path, wanted: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let hit = entries
        .flatten()
        .find(|e| e.file_name() == wanted && e.file_type().is_ok_and(|t| t.is_file()))?;
    Some(dir.join(hit.file_name()))
}

// Every file named `wanted` in a project folder of `root`.
fn matches_in(root: &Path, wanted: &str) -> Vec<PathBuf> {
    let projects = root.join("projects");
    let Ok(entries) = fs::read_dir(&projects) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|project| file_named(&projects.join(project.file_name()), wanted))
        .collect()
}

/// The transcript of session `sid` under any of `roots` (`<root>/projects/<project>/<sid>.jsonl`),
/// or `None` (`findTranscript`). Found by listing every project folder and comparing names; `sid`
/// is never joined into a path. The same session in two profiles (one account in `~/.claude` and
/// in a login profile): the most recently modified file wins, because that is the one being
/// written, and of two equally recent the first found.
pub fn find_transcript(roots: &[PathBuf], sid: &str) -> Option<PathBuf> {
    let wanted = format!("{sid}.jsonl");
    let mut files: Vec<PathBuf> = roots.iter().flat_map(|root| matches_in(root, &wanted)).collect();
    if files.len() <= 1 {
        return files.pop();
    }
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for file in files {
        let Some(at) = fs::metadata(&file).and_then(|m| m.modified()).ok() else { continue };
        if best.as_ref().is_none_or(|(top, _)| at > *top) {
            best = Some((at, file));
        }
    }
    best.map(|(_, file)| file)
}

/// How many sessions keep their transcript's path. Agent panes open at once, with room to spare.
pub const PATH_CACHE_MAX: usize = 64;

/// The roots a reader looks in, asked at every scan: accounts come and go while the app runs.
type Roots = Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// Reads a session's context fill (`ContextReader`), and remembers where each session's transcript
/// is, so the scan over every project folder runs once per session and not once per read. Shared
/// by every pane of the app; a read runs on whichever thread calls it, never under the lock.
///
/// Only a FOUND transcript is remembered. Claude Code creates the file with the session's first
/// message, so "missing" is the normal state of a fresh session and must not stick.
pub struct ContextReader {
    roots: Roots,
    limits: TailLimits,
    /// Oldest first.
    paths: Mutex<VecDeque<(String, PathBuf)>>,
}

impl ContextReader {
    pub fn new(roots: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static) -> Self {
        ContextReader {
            roots: Box::new(roots),
            limits: TailLimits::default(),
            paths: Mutex::default(),
        }
    }

    pub fn with_limits(self, limits: TailLimits) -> Self {
        ContextReader { limits, ..self }
    }

    fn paths(&self) -> std::sync::MutexGuard<'_, VecDeque<(String, PathBuf)>> {
        self.paths.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The reading for `sid`, or `None`. `sid` is whatever came over the pane's PTY.
    pub fn read(&self, sid: &str) -> Option<ContextReading> {
        // THE check of this sink: before the cache, before the roots, before the disk.
        if !is_session_id(sid) {
            return None;
        }
        let known = self.paths().iter().find(|(s, _)| s == sid).map(|(_, file)| file.clone());
        if let Some(file) = known {
            match read_context_tail(&file, self.limits) {
                Ok(reading) => return reading,
                // The remembered file is gone: look for the session again.
                Err(_) => self.paths().retain(|(s, _)| s != sid),
            }
        }
        let file = find_transcript(&(self.roots)(), sid)?;
        self.remember(sid, file.clone());
        read_context_tail(&file, self.limits).ok().flatten()
    }

    /// The title of session `sid` ([`read_title_tail`]), from the transcript [`Self::read`] found
    /// for it: `None` before that, or without a title.
    pub fn title(&self, sid: &str) -> Option<String> {
        let file = self.paths().iter().find(|(s, _)| s == sid).map(|(_, file)| file.clone())?;
        read_title_tail(&file, self.limits.chunk)
    }

    fn remember(&self, sid: &str, file: PathBuf) {
        let mut paths = self.paths();
        // Two panes on one session can both have scanned: the later finding replaces the earlier.
        paths.retain(|(s, _)| s != sid);
        paths.push_back((sid.to_owned(), file));
        if paths.len() > PATH_CACHE_MAX {
            paths.pop_front();
        }
    }
}

/// While the agent works: at most one read in this long.
pub const WORKING_READ_INTERVAL: Duration = Duration::from_secs(30);

/// WHEN a pane reads its session's context fill, and which reading it may show
/// (`ContextSchedule`). Driven by Pulse lines, never by a timer: a pane that rests costs nothing.
///
/// - A turn end (done, waiting, idle) always reads: that is when the number last moved.
/// - While working, lines arrive with every tool call, so at most one read per
///   [`WORKING_READ_INTERVAL`]. A long autonomous turn stays current that way.
/// - One read in the air per pane. A turn end that arrives meanwhile is owed exactly one read once
///   the first lands, however many arrive; a working line meanwhile is owed none.
/// - A reading is shown only for the session it was read for, and only while the pane has a live
///   status. Without one, with a status that names no session, after the session ended (key
///   `idle`), or on another session's first line, what was shown is gone at once. SessionStart
///   (`ready`) is a live session and reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextSchedule {
    /// The session the pane is on, or `None` while it shows none.
    pub sid: Option<String>,
    /// The session a read in the air was asked for.
    pub flight: Option<String>,
    /// A read is owed as soon as the one in the air lands.
    pub again: bool,
    /// When the last read for `sid` was STARTED, on a monotonic clock.
    pub last_read_at: Option<Instant>,
    /// What the header shows: the last reading for `sid`.
    pub reading: Option<ContextReading>,
}

/// A decision: the next state, and the session to read NOW.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextStep {
    pub state: ContextSchedule,
    pub read: Option<String>,
}

// The session a status puts the pane on: none for no status, the shell's exit, a line without a
// session id, or the end of the session (the hook's SessionEnd line is key `idle` and still
// carries the id, but the agent is gone, so its number is old).
fn session_of(info: Option<&PulseInfo>) -> Option<&str> {
    let info = info?;
    if info.status == Status::Exited || info.key == Some(Key::Idle) {
        return None;
    }
    info.sid.as_deref()
}

fn start(state: ContextSchedule, sid: &str, now: Instant) -> ContextStep {
    let state = ContextSchedule {
        flight: Some(sid.to_owned()),
        again: false,
        last_read_at: Some(now),
        ..state
    };
    ContextStep { state, read: Some(sid.to_owned()) }
}

impl ContextSchedule {
    /// A Pulse status arrived for the pane, or it has none (`None`; also what a pane passes that
    /// may not read: an SSH pane, whose transcript is on the far side).
    pub fn on_status(&self, info: Option<&PulseInfo>, now: Instant) -> ContextStep {
        let Some(sid) = session_of(info) else {
            // Nothing is shown and nothing is owed. A read in the air stays in the air (it cannot
            // be called back); its answer is dropped when it lands, being for no session here.
            let state =
                ContextSchedule { flight: self.flight.clone(), ..ContextSchedule::default() };
            return ContextStep { state, read: None };
        };
        // Another session than before: its first line reads at once, whatever the last one read.
        let state = if self.sid.as_deref() == Some(sid) {
            self.clone()
        } else {
            let flight = self.flight.clone();
            ContextSchedule { sid: Some(sid.to_owned()), flight, ..ContextSchedule::default() }
        };
        let turn_end = info.is_some_and(|i| i.status != Status::Working);
        let recent = state
            .last_read_at
            .is_some_and(|at| now.saturating_duration_since(at) < WORKING_READ_INTERVAL);
        if !turn_end && recent {
            return ContextStep { state, read: None };
        }
        if state.flight.is_none() {
            return start(state, sid, now);
        }
        // A read is in the air. A turn end is owed one more, and so is a session the flight is not
        // for; a working line of the session being read is not.
        let owed = turn_end || state.flight.as_deref() != Some(sid);
        let state = if owed { ContextSchedule { again: true, ..state } } else { state };
        ContextStep { state, read: None }
    }

    /// The read that was asked for `sid` landed: `reading`, or `None` for none (also a failed
    /// read). An answer for a session the pane is no longer on is dropped: shown, it would be
    /// another session's number under this one's name.
    pub fn on_answer(
        &self,
        sid: &str,
        reading: Option<ContextReading>,
        now: Instant,
    ) -> ContextStep {
        let reading = if self.sid.as_deref() == Some(sid) { reading } else { self.reading.clone() };
        let state = ContextSchedule { flight: None, reading, ..self.clone() };
        match state.sid.clone() {
            Some(sid) if state.again => start(state, &sid, now),
            _ => ContextStep { state: ContextSchedule { again: false, ..state }, read: None },
        }
    }
}

#[cfg(test)]
mod tests;
