//! A day of the agents, for Home: each conversation's turns that day, as Claude Code and Codex wrote
//! them down ([`Reader::day`]). A turn goes from what the user asked to the last row before the next
//! message, or to where the agent said it is done; what it does after that by itself, as when
//! something it started ends, is a turn without words. Where it asked the user, it waited for them;
//! for a permission that stands in no file, so the app notes what it saw ([`Waits`]).
//!
//! A conversation's file only grows: it is read on from where the last read ended. As in
//! `crate::earlier` the files are the agents' own, listed and read and never written, and what stands
//! in them is text from outside.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use serde_json::value::RawValue;
use trunkr_config::format::parse;

use crate::context::SYNTHETIC_MODEL;
use crate::earlier::{self, Home, Log, Talk};
use crate::handoff::takes_over;
use crate::usage::date_parse;
use crate::{Agent, codex};

pub mod band;
mod waits;

pub use waits::Waits;

/// A row this soon after a turn's last one belongs to it, even where that one said it is over: an
/// answer is several rows. And a word of the user's this soon after a turn began is what began it.
const NEAR: u64 = 10_000;
/// The most of a file that is read: of a longer one the end.
const MOST: u64 = 512 * 1024 * 1024;
/// How far a file's first rows are looked at for when it began.
const BEGIN_MOST: u64 = 4 * 1024 * 1024;
/// So many files' turns are kept for the next look.
const KEPT: usize = 600;
/// Tokens are summed up by the quarter of an hour: no time zone's day begins between two.
const QUARTER: u64 = 15 * 60_000;

/// From when to when (ms since the epoch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub from: u64,
    pub to: u64,
}

impl Span {
    pub fn ms(self) -> u64 {
        self.to.saturating_sub(self.from)
    }

    /// What of it lies in `other`.
    pub fn within(self, other: Span) -> Option<Span> {
        let part = Span { from: self.from.max(other.from), to: self.to.min(other.to) };
        (part.from <= part.to).then_some(part)
    }
}

/// `spans` in order, those that meet as one.
pub fn joined(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|span| span.from);
    let mut out: Vec<Span> = Vec::new();
    for span in spans {
        match out.last_mut().filter(|last| span.from <= last.to) {
            Some(last) => last.to = last.to.max(span.to),
            None => out.push(span),
        }
    }
    out
}

/// A turn of an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub span: Span,
    /// What the user asked for, on one line; `None` where the agent went on by itself.
    pub asked: Option<String>,
    /// It came to its end. Else its agent is at it, or was ended.
    pub over: bool,
    /// The same in a copy of the conversation.
    id: u64,
}

impl Turn {
    /// One that goes on, and that stands in no file yet.
    pub fn running(span: Span) -> Turn {
        Turn { span, asked: None, over: false, id: 0 }
    }
}

/// A conversation's day.
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub talk: Talk,
    /// In order, none empty; one that went on over midnight as far as it was in the day.
    pub turns: Vec<Turn>,
    /// When it asked the user something and waited for that.
    pub waits: Vec<Span>,
    /// What the agent said last, where that was on the day.
    pub said: Option<String>,
}

/// What a conversation's file says of its turns, as far as it was read.
#[derive(Clone, Debug, Default)]
struct Rows {
    /// Read up to this byte.
    at: u64,
    /// When its first row was written.
    began: Option<u64>,
    turns: Vec<Turn>,
    /// The last turn is not over: what comes belongs to it.
    runs: bool,
    /// A command of the user's: a turn only if the agent does something about it.
    command: Option<(u64, String, u64)>,
    /// What the agent asks the user, by its id, and since when.
    asks: Option<(String, u64)>,
    waits: Vec<Span>,
    said: Option<(u64, String)>,
    /// A conversation of a program's own, or of an agent's helper.
    not_the_users: bool,
    /// Codex's: how many tokens it says it used in all, and what came to that when.
    used: f64,
    tokens: Vec<(u64, f64)>,
}

/// The top of a row, its fields as they are written: a row can hold a whole file.
type Fields<'a> = HashMap<String, &'a RawValue>;

fn fields(json: &str) -> Option<Fields<'_>> {
    serde_json::from_str(json).ok()
}

/// The text field `key`, without escapes as all are that are asked for here.
fn plain<'a>(fields: &Fields<'a>, key: &str) -> &'a str {
    fields.get(key).and_then(|v| v.get().strip_prefix('"')?.strip_suffix('"')).unwrap_or_default()
}

fn is(fields: &Fields, key: &str) -> bool {
    fields.get(key).is_some_and(|v| v.get() == "true")
}

fn time(fields: &Fields) -> Option<u64> {
    let at = date_parse(plain(fields, "timestamp"), &chrono::Utc)?;
    (at > 0.0).then_some(at as u64)
}

fn hashed(id: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

impl Rows {
    /// Reads on in `file` up to its size `size`. `None` when `abort` was set before the end.
    fn follow(&mut self, agent: Agent, file: &Path, size: u64, abort: &AtomicBool) -> Option<()> {
        if size < self.at {
            // Another one under its name.
            *self = Rows { began: self.began, ..Rows::default() };
        }
        if size == self.at {
            return Some(());
        }
        let open = || -> io::Result<BufReader<File>> {
            let mut file = File::open(file)?;
            file.seek(SeekFrom::Start(self.at.max(size.saturating_sub(MOST))))?;
            Ok(BufReader::with_capacity(256 * 1024, file))
        };
        // Gone meanwhile, or held by its program: what was read stays.
        let Ok(mut reader) = open() else { return Some(()) };
        self.at = self.at.max(size.saturating_sub(MOST));
        let mut row = Vec::new();
        loop {
            if abort.load(Ordering::Relaxed) {
                return None;
            }
            row.clear();
            // A row without its end is being written: the next read has it whole.
            if !reader.read_until(b'\n', &mut row).is_ok_and(|n| n > 0) || row.pop() != Some(b'\n')
            {
                return Some(());
            }
            self.at += row.len() as u64 + 1;
            let Ok(row) = std::str::from_utf8(&row) else { continue };
            match agent {
                Agent::Codex => self.codex(row),
                _ => self.claude(row),
            };
        }
    }

    /// A row of Claude Code's. `None`: nothing of a turn.
    fn claude(&mut self, row: &str) -> Option<()> {
        let fields = fields(row)?;
        let kind = plain(&fields, "type");
        if !matches!(kind, "user" | "assistant" | "system") {
            return None;
        }
        let at = time(&fields)?;
        let id = hashed(plain(&fields, "uuid"));
        let helper = is(&fields, "isSidechain");
        if kind == "system" {
            if plain(&fields, "subtype") == "turn_duration" && !helper {
                self.ends(at);
            }
            return Some(());
        }
        let message = fields.get("message")?.get();
        if helper {
            self.works(at, id);
            return Some(());
        }
        if kind == "assistant" {
            let message = parse(message).ok()?;
            let error = is(&fields, "isApiErrorMessage");
            // What the program fills in as it goes on with a turn that was cut off: until then nobody
            // worked, and that can be a night.
            if !error && message["model"] == SYNTHETIC_MODEL {
                return None;
            }
            self.works(at, id);
            for part in message["content"].as_array().into_iter().flatten() {
                match part["type"].as_str() {
                    Some("text") if !error => {
                        self.says(at, part["text"].as_str().unwrap_or_default())
                    }
                    Some("tool_use")
                        if matches!(
                            part["name"].as_str(),
                            Some("AskUserQuestion" | "ExitPlanMode")
                        ) =>
                    {
                        self.asks = part["id"].as_str().map(|id| (id.to_owned(), at));
                    }
                    _ => {}
                }
            }
            if message["stop_reason"] == "end_turn" || error {
                self.ends(at);
            }
            return Some(());
        }
        if message.contains("\"tool_use_id\"") {
            if self.asks.as_ref().is_some_and(|(id, _)| message.contains(id.as_str())) {
                self.answered(at);
            }
            self.works(at, id);
            return Some(());
        }
        if is(&fields, "isMeta") || is(&fields, "isCompactSummary") {
            return None;
        }
        let text = words_of(&parse(message).ok()?["content"]);
        if text.trim_start().starts_with("[Request interrupted") {
            self.answered(at);
            self.ends(at);
            return Some(());
        }
        // Where Claude Code says who wrote it, that counts.
        let origin = fields.get("origin").and_then(|origin| parse(origin.get()).ok());
        if origin.is_some_and(|origin| origin["kind"] != "human") {
            return None;
        }
        let said = earlier::said_by_user(&text)?;
        self.answered(at);
        // A command may be one the program answers itself, and then nobody worked.
        if said.starts_with(['/', '!']) {
            self.command = Some((at, said, id));
        } else {
            self.begins(at, Some(&said), id);
        }
        Some(())
    }

    /// A row of Codex's.
    fn codex(&mut self, row: &str) -> Option<()> {
        let fields = fields(row)?;
        let at = time(&fields)?;
        match plain(&fields, "type") {
            "session_meta" => {
                let meta = parse(fields.get("payload")?.get()).ok()?;
                self.not_the_users = !codex::in_a_pane(&meta);
                return Some(());
            }
            "event_msg" => {}
            _ => {
                if self.runs {
                    self.works(at, 0);
                }
                return Some(());
            }
        }
        let payload = fields.get("payload")?.get();
        let event = self::fields(payload)?;
        let kind = plain(&event, "type");
        let id = hashed((plain(&fields, "timestamp"), kind));
        if codex::BEGINS.contains(&kind) {
            // The user's words may stand before it.
            let began = self.runs && self.turns.last().is_some_and(|t| t.span.ms() < NEAR);
            if !began || self.turns.last().is_some_and(|t| t.asked.is_none()) {
                self.begins(at, None, id);
            }
        } else if codex::ENDS.contains(&kind) {
            self.ends(at);
        } else if kind == "user_message" {
            let text = parse(payload).ok()?["message"].as_str()?.to_owned();
            let own = self.turns.last_mut().filter(|turn| {
                self.runs && turn.asked.is_none() && at.saturating_sub(turn.span.from) < NEAR
            });
            match own {
                Some(turn) => turn.asked = asked(&text),
                None => self.begins(at, Some(&text), id),
            }
        } else if kind == "agent_message" {
            let text = parse(payload).ok()?["message"].as_str()?.to_owned();
            self.says(at, &text);
            self.goes_on(at);
        } else {
            if kind == "token_count" {
                let info = &parse(payload).ok()?["info"]["total_token_usage"];
                self.uses(at, info["total_tokens"].as_f64().unwrap_or(0.0));
            }
            self.goes_on(at);
        }
        Some(())
    }

    /// The user's words, or the agent's own start without any.
    fn begins(&mut self, at: u64, said: Option<&str>, id: u64) {
        self.command = None;
        let asked = said.and_then(asked);
        self.turns.push(Turn { span: Span { from: at, to: at }, asked, over: false, id });
        self.runs = true;
    }

    /// The agent did something.
    fn works(&mut self, at: u64, id: u64) {
        if let Some((from, said, id)) = self.command.take() {
            self.begins(from, Some(&said), id);
        }
        let near = |turn: &Turn| at.saturating_sub(turn.span.to) < NEAR;
        if self.runs || self.turns.last().is_some_and(near) {
            if let Some(last) = self.turns.last_mut() {
                last.span.to = last.span.to.max(at);
                last.over = false;
            }
            self.runs = true;
        } else {
            self.begins(at, None, id);
        }
    }

    /// Something was written that begins no turn.
    fn goes_on(&mut self, at: u64) {
        if self.runs {
            self.works(at, 0);
        }
    }

    fn ends(&mut self, at: u64) {
        self.command = None;
        if let Some(last) = self.turns.last_mut().filter(|_| self.runs) {
            last.span.to = last.span.to.max(at);
            last.over = true;
        }
        self.runs = false;
    }

    /// The user answered what was asked, or said something else instead.
    fn answered(&mut self, at: u64) {
        if let Some((_, from)) = self.asks.take() {
            self.waits.push(Span { from, to: at.max(from) });
        }
    }

    fn says(&mut self, at: u64, text: &str) {
        if !text.trim().is_empty() {
            self.said = Some((at, earlier::short(text.trim(), earlier::WORDS_CHARS)));
        }
    }

    /// Codex says how many tokens the conversation used so far; often twice the same.
    fn uses(&mut self, at: u64, total: f64) {
        let more = total - self.used;
        if more <= 0.0 {
            return;
        }
        self.used = total;
        let quarter = at - at % QUARTER;
        match self.tokens.last_mut().filter(|(when, _)| *when == quarter) {
            Some((_, tokens)) => *tokens += more,
            None => self.tokens.push((quarter, more)),
        }
    }
}

/// What the user asked for, as a turn says it.
fn asked(said: &str) -> Option<String> {
    earlier::line(said).filter(|_| !takes_over(said.trim()))
}

/// The words of a message, without its pictures and files.
fn words_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        parts => {
            let parts = parts.as_array().into_iter().flatten();
            let texts = parts.filter(|part| part["type"] == "text");
            texts.filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n\n")
        }
    }
}

/// When the conversation in `file` began: the time of its first row that has one.
fn began(file: &Path) -> Option<u64> {
    let mut rows = BufReader::new(io::Read::take(File::open(file).ok()?, BEGIN_MOST));
    let mut row = Vec::new();
    loop {
        row.clear();
        if rows.read_until(b'\n', &mut row).ok()? == 0 {
            return None;
        }
        let at = std::str::from_utf8(&row).ok().and_then(fields).and_then(|row| time(&row));
        if at.is_some() {
            return at;
        }
    }
}

/// Reads days, and keeps what it read for the next one.
#[derive(Default)]
pub struct Reader {
    files: HashMap<PathBuf, Rows>,
    talks: earlier::Known,
}

impl Reader {
    /// The conversations of `homes` in which something was done in `day`, in the order they began
    /// that day. Touches the disk, and the first look at a day long ago reads many files: never on
    /// the UI's thread. `None` when `abort` was set before the end.
    pub fn day(&mut self, homes: &[Home], day: Span, abort: &AtomicBool) -> Option<Vec<Lane>> {
        // The newest first: what was not written since the day began has nothing of it.
        let logs = earlier::logs(homes, None);
        let logs = logs.into_iter().take_while(|log| log.written_ms() >= day.from);
        let (mut used, mut found) = (HashSet::new(), Vec::new());
        for log in logs {
            if abort.load(Ordering::Relaxed) {
                return None;
            }
            let rows = self.files.entry(log.file.clone()).or_default();
            used.insert(log.file.clone());
            rows.began = rows.began.or_else(|| began(&log.file));
            let Some(since) = rows.began.filter(|began| *began < day.to) else { continue };
            rows.follow(log.thread.agent, &log.file, log.size(), abort)?;
            if rows.turns_in(day).next().is_some() && !rows.not_the_users {
                let last = rows.turns.last().map_or(0, |turn| turn.span.to);
                found.push((since, std::cmp::Reverse(last), log));
            }
        }
        // A conversation that went on from another one's copy has its turns too: they show in the one
        // that went on longer.
        found.sort_by_key(|(since, last, _)| (*since, *last));
        let mut seen = HashSet::new();
        let mut lanes = Vec::new();
        for (_, _, log) in found {
            let rows = &self.files[&log.file];
            let turns: Vec<Turn> = rows.turns_in(day).filter(|t| seen.insert(t.id)).collect();
            if turns.is_empty() {
                continue;
            }
            let talk = self.talks.get(&log).unwrap_or_else(|| {
                let talk = earlier::read(&log);
                self.talks.put(log, talk.clone());
                talk
            });
            let Some(talk) = talk else { continue };
            lanes.push(Lane {
                talk,
                waits: rows.waits.iter().filter_map(|wait| wait.within(day)).collect(),
                said: rows
                    .said
                    .clone()
                    .filter(|(at, _)| (day.from..day.to).contains(at))
                    .map(|s| s.1),
                turns,
            });
        }
        lanes.sort_by_key(|lane| lane.turns[0].span.from);
        if self.files.len() > KEPT {
            self.files.retain(|file, _| used.contains(file));
        }
        Some(lanes)
    }
}

impl Rows {
    fn turns_in(&self, day: Span) -> impl Iterator<Item = Turn> {
        self.turns
            .iter()
            .filter(move |turn| turn.span.from < day.to)
            .filter_map(move |turn| Some(Turn { span: turn.span.within(day)?, ..turn.clone() }))
    }
}

/// What Codex's conversation in `log` adds to the days: when the user said something, each turn's end
/// with how long it took, and the tokens by the quarter of an hour they were used in.
pub(crate) struct Sums {
    pub asked: Vec<u64>,
    pub took: Vec<(u64, u64)>,
    pub tokens: Vec<(u64, f64)>,
}

/// The [`Sums`] of Codex's conversation in `log`. Reads all of it. `None` when `abort` was set.
pub(crate) fn sums(log: &Log, abort: &AtomicBool) -> Option<Sums> {
    let mut rows = Rows::default();
    rows.follow(Agent::Codex, &log.file, log.size(), abort)?;
    // What a helper did is in the turn that waited for it.
    let turns = if rows.not_the_users { Vec::new() } else { rows.turns };
    Some(Sums {
        asked: turns.iter().filter(|t| t.asked.is_some()).map(|t| t.span.from).collect(),
        took: turns.iter().map(|t| (t.span.to, t.span.ms())).collect(),
        tokens: rows.tokens,
    })
}

/// A day's bounds.
impl From<Range<u64>> for Span {
    fn from(range: Range<u64>) -> Span {
        Span { from: range.start, to: range.end }
    }
}

#[cfg(test)]
mod tests;
