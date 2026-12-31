//! What an agent's own record of its conversation says of the last turn. The app's note says who was
//! at work when the app was last there to see it; a terminal can have run on since, and an agent can
//! have got done in the moment the app went. Files others write: the end of one is read, up to a
//! size, and a row that is not known says nothing.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::Value;
use trunkr_core::clock::epoch_ms;

use crate::Agent;
use crate::agent_session::Thread;
use crate::codex::{self, TurnEnd};
use crate::context::{SYNTHETIC_MODEL, find_transcript};
use crate::limits::{end_of, rows, time_of};

/// What the last row that counts says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// The turn runs, or nobody can tell.
    Open,
    /// It asked the user something and has no answer.
    Asks,
    /// It is over: done, or broken off.
    Over,
    /// The user stopped it.
    Stopped,
}

/// That, and when the row was written (ms since the epoch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub said: Said,
    pub at: u64,
}

impl Record {
    pub const NOTHING: Record = Record { said: Said::Open, at: 0 };
}

/// Where the agents keep their conversations here.
#[derive(Clone, Debug, Default)]
pub struct Homes {
    /// Claude Code's folders, one for each account.
    pub claude: Vec<PathBuf>,
    pub codex: Vec<PathBuf>,
}

impl Homes {
    /// What the record of `thread` says of its last turn, which began `since`, and when that record
    /// was written last. OpenCode's lies in a database: only OpenCode itself reads that. Touches the
    /// disk.
    pub fn look(&self, thread: &Thread, since: u64) -> (Record, u64) {
        let written = |file: &Path| {
            std::fs::metadata(file).and_then(|m| m.modified()).map(epoch_ms).unwrap_or_default()
        };
        match thread.agent {
            Agent::Claude => match find_transcript(&self.claude, &thread.id) {
                Some(file) => {
                    let said = end_of(&file).map(|text| claude(&text));
                    (said.unwrap_or(Record::NOTHING), written(&file))
                }
                None => (Record::NOTHING, 0),
            },
            Agent::Codex => {
                let since = UNIX_EPOCH + Duration::from_millis(since);
                let mut last = 0;
                let mut ends = self.codex.iter().filter_map(|home| {
                    let file = codex::file_of(home, &thread.id)?;
                    last = last.max(written(&file));
                    codex::ended(home, &thread.id, since)
                });
                let record = match ends.next() {
                    // At its limit it is not done.
                    Some((TurnEnd::Limit(_) | TurnEnd::LimitNearby(_) | TurnEnd::Open, _))
                    | None => Record::NOTHING,
                    Some((TurnEnd::Fine | TurnEnd::Broken, at)) => Record { said: Said::Over, at },
                };
                drop(ends);
                (record, last)
            }
            Agent::OpenCode | Agent::Program => (Record::NOTHING, 0),
        }
    }
}

/// What an agent waited for as the app went: what it wanted, in a few words, and exactly what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub wanted: &'static str,
    pub what: String,
}

/// More of it than anybody needs to know it again: nothing is agreed to by it.
const MOST: usize = 600;

impl Asked {
    fn of(wanted: &'static str, what: &str) -> Option<Asked> {
        let mut text: String = what.trim().chars().take(MOST).collect();
        if what.trim().chars().nth(MOST).is_some() {
            text.push('\u{2026}');
        }
        (!text.is_empty()).then_some(Asked { wanted, what: text })
    }
}

impl Homes {
    /// What the agent in `thread` waited for the user with, as its own record has it: the last thing
    /// it wanted that nothing came of. Touches the disk.
    pub fn asked(&self, thread: &Thread) -> Option<Asked> {
        match thread.agent {
            Agent::Claude => claude_asked(&end_of(&find_transcript(&self.claude, &thread.id)?)?),
            Agent::Codex => {
                let file = |home: &PathBuf| codex::file_of(home, &thread.id);
                codex_asked(&end_of(&self.codex.iter().find_map(file)?)?)
            }
            Agent::OpenCode | Agent::Program => None,
        }
    }
}

/// Of calls made at once, the first one without a result: they ask one after the other.
fn claude_asked(text: &[u8]) -> Option<Asked> {
    let (mut done, mut open, mut message) = (Vec::new(), None, None);
    for row in rows(text, "\"tool_use").filter(|row| row["isSidechain"] != true).take(64) {
        let own = row["message"]["id"].clone();
        for b in row["message"]["content"].as_array().into_iter().flatten().rev() {
            if b["type"] == "tool_result" {
                done.push(b["tool_use_id"].clone());
            } else if b["type"] == "tool_use" {
                if message.get_or_insert_with(|| own.clone()) != &own {
                    return open;
                }
                if !done.contains(&b["id"]) {
                    open = claude_wanted(b["name"].as_str()?, &b["input"]);
                }
            }
        }
    }
    open
}

fn claude_wanted(tool: &str, input: &Value) -> Option<Asked> {
    let of = |wanted, key: &str| Asked::of(wanted, input[key].as_str()?);
    match tool {
        "AskUserQuestion" => {
            let all = input["questions"].as_array().into_iter().flatten();
            let all: Vec<&str> = all.filter_map(|q| q["question"].as_str()).collect();
            Asked::of("It asked", &all.join("\n"))
        }
        "ExitPlanMode" => of("It had a plan", "plan"),
        "Bash" | "PowerShell" => of("It wanted to run", "command"),
        "Write" | "Edit" | "MultiEdit" => of("It wanted to change", "file_path"),
        "NotebookEdit" => of("It wanted to change", "notebook_path"),
        "Read" => of("It wanted to read", "file_path"),
        "WebFetch" => of("It wanted to open", "url"),
        _ => Asked::of("It wanted to use", tool),
    }
}

fn codex_asked(text: &[u8]) -> Option<Asked> {
    let mut done = Vec::new();
    for row in rows(text, "\"call_id\"").take(64) {
        let call = &row["payload"];
        match call["type"].as_str().unwrap_or_default() {
            "function_call_output" | "custom_tool_call_output" => {
                done.push(call["call_id"].clone())
            }
            "function_call" if !done.contains(&call["call_id"]) => {
                let input: Value = serde_json::from_str(call["arguments"].as_str()?).ok()?;
                let command = input.get("cmd").or(input.get("command"));
                let words = |list: &Vec<Value>| {
                    list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
                };
                let command = command.and_then(|c| {
                    c.as_str().map(str::to_owned).or_else(|| c.as_array().map(words))
                });
                return match command {
                    Some(command) => Asked::of("It wanted to run", &command),
                    None => Asked::of("It wanted to use", call["name"].as_str()?),
                };
            }
            "custom_tool_call" if !done.contains(&call["call_id"]) => {
                return Asked::of("It wanted to change", "files");
            }
            _ => {}
        }
    }
    None
}

/// What the end `text` of a transcript of Claude Code's says.
fn claude(text: &[u8]) -> Record {
    let known = rows(text, "\"timestamp\"").find_map(|row| {
        let said = claude_row(&row)?;
        Some(Record { said, at: time_of(&row)? as u64 })
    });
    known.unwrap_or(Record::NOTHING)
}

/// `None`: the row says nothing of a turn, and the one before it decides.
fn claude_row(row: &Value) -> Option<Said> {
    if row["isSidechain"] == true {
        return None;
    }
    let content = &row["message"]["content"];
    let blocks = || content.as_array().into_iter().flatten();
    let text = || content.as_str().or_else(|| blocks().find_map(|b| b["text"].as_str()));
    let text = text().unwrap_or_default().trim_start();
    if row["isMeta"] == true {
        // A hook at the turn's end handed it the next text, a queued one: it goes on.
        return text.starts_with("Stop hook feedback").then_some(Said::Open);
    }
    match row["type"].as_str()? {
        "system" => {
            let ends =
                matches!(row["subtype"].as_str(), Some("turn_duration" | "stop_hook_summary"));
            ends.then_some(Said::Over)
        }
        "assistant" => {
            if row["isApiErrorMessage"] == true {
                return Some(Said::Over);
            }
            // Filled in as it goes on with a turn that was cut off: nobody said that.
            if row["message"]["model"] == SYNTHETIC_MODEL {
                return None;
            }
            let mut tools = blocks().filter(|b| b["type"] == "tool_use").peekable();
            if tools.peek().is_some() {
                let asks = |b: &Value| {
                    matches!(b["name"].as_str(), Some("AskUserQuestion" | "ExitPlanMode"))
                };
                return Some(if tools.any(asks) { Said::Asks } else { Said::Open });
            }
            let over = matches!(
                row["message"]["stop_reason"].as_str(),
                Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
            );
            Some(if over { Said::Over } else { Said::Open })
        }
        "user" => {
            if blocks().any(|b| b["type"] == "tool_result") {
                return Some(Said::Open);
            }
            if text.starts_with("[Request interrupted by user") {
                return Some(Said::Stopped);
            }
            // A command of the terminal's own begins no turn.
            let own = ["<command-", "<local-command", "<bash-"];
            (!own.iter().any(|tag| text.starts_with(tag))).then_some(Said::Open)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn said(rows: &[Value]) -> (Said, u64) {
        let text: Vec<String> = rows.iter().map(Value::to_string).collect();
        let record = claude(text.join("\n").as_bytes());
        (record.said, record.at)
    }

    fn row(kind: &str, second: u64, message: Value) -> Value {
        let at = format!("1970-01-01T00:00:{second:02}.000Z");
        json!({"type": kind, "timestamp": at, "message": message})
    }

    fn says(second: u64, stop: Value) -> Value {
        let text = json!([{"type": "text", "text": "so"}]);
        row("assistant", second, json!({"stop_reason": stop, "content": text}))
    }

    fn uses(second: u64, tool: &str) -> Value {
        let tool = json!([{"type": "tool_use", "name": tool, "id": "t1", "input": {}}]);
        row("assistant", second, json!({"stop_reason": "tool_use", "content": tool}))
    }

    /// WHEN an agent waited for the user as the app went THEN its record says what for: the first of
    /// its calls that nothing came of, and none that is done.
    #[test]
    fn a_record_says_what_was_asked() {
        let of = |rows: &[Value]| {
            let text: Vec<String> = rows.iter().map(Value::to_string).collect();
            claude_asked(text.join("\n").as_bytes()).map(|asked| (asked.wanted, asked.what))
        };
        let call = |id: &str, tool: &str, input: Value| {
            let tool = json!([{"type": "tool_use", "name": tool, "id": id, "input": input}]);
            json!({"type": "assistant", "message": {"id": "m2", "content": tool}})
        };
        let result = |id: &str| {
            let done = json!([{"type": "tool_result", "tool_use_id": id, "content": "ok"}]);
            json!({"type": "user", "message": {"content": done}})
        };
        let before = json!({"type": "assistant", "message": {"id": "m1", "content":
            [{"type": "tool_use", "name": "Read", "id": "t0", "input": {"file_path": "a"}}]}});
        let first = call("t1", "Bash", json!({"command": "npm test"}));
        let second = call("t2", "Edit", json!({"file_path": "src/a.rs"}));
        let rows = [before, first, second];
        assert_eq!(of(&rows), Some(("It wanted to run", "npm test".into())));
        let rows = [&rows[..], &[result("t1")]].concat();
        assert_eq!(of(&rows), Some(("It wanted to change", "src/a.rs".into())));
        assert_eq!(of(&[&rows[..], &[result("t2")]].concat()), None);
        let ask = json!({"questions": [{"question": "Red?"}, {"question": "Or blue?"}]});
        let asked = of(&[call("t3", "AskUserQuestion", ask)]);
        assert_eq!(asked, Some(("It asked", "Red?\nOr blue?".into())));
        let long = "x".repeat(5_000);
        let (_, what) = of(&[call("t4", "Bash", json!({"command": long}))]).unwrap();
        assert_eq!(what.chars().count(), MOST + 1);
        let row = |payload: Value| json!({"type": "response_item", "payload": payload}).to_string();
        let shell = json!({"type": "function_call", "name": "exec_command", "call_id": "c1",
            "arguments": "{\"cmd\": \"cargo test\"}"});
        let asked = codex_asked(row(shell.clone()).as_bytes()).unwrap();
        assert_eq!((asked.wanted, asked.what.as_str()), ("It wanted to run", "cargo test"));
        let done = json!({"type": "function_call_output", "call_id": "c1", "output": "ok"});
        let both = [row(shell), row(done)].join("\n");
        assert_eq!(codex_asked(both.as_bytes()), None);
    }

    /// WHEN the last turn ended by itself, or the user stopped it, THEN the record says so; while a
    /// tool runs, or after the user's word, it does not.
    #[test]
    fn a_transcript_says_how_its_last_turn_stands() {
        let prompt = |s| row("user", s, json!({"content": "Fix it"}));
        let result = json!({"content": [{"type": "tool_result", "content": "ok"}]});
        assert_eq!(said(&[prompt(1), says(2, json!("end_turn"))]), (Said::Over, 2_000));
        assert_eq!(said(&[says(1, json!("end_turn")), prompt(2)]), (Said::Open, 2_000));
        assert_eq!(said(&[prompt(1), uses(2, "Bash")]), (Said::Open, 2_000));
        assert_eq!(said(&[uses(1, "Bash"), row("user", 2, result)]).0, Said::Open);
        assert_eq!(said(&[prompt(1), says(2, Value::Null)]).0, Said::Open);
        let stop = json!({"content": [{"type": "text", "text": "[Request interrupted by user]"}]});
        assert_eq!(said(&[uses(1, "Bash"), row("user", 2, stop)]), (Said::Stopped, 2_000));
        let time = json!({"type": "system", "subtype": "turn_duration", "durationMs": 5,
            "timestamp": "1970-01-01T00:00:03.000Z"});
        assert_eq!(said(&[prompt(1), says(2, Value::Null), time]), (Said::Over, 3_000));
        assert_eq!(said(&[]), (Said::Open, 0));
    }

    #[test]
    fn a_question_without_an_answer_waits_for_the_user() {
        assert_eq!(said(&[uses(4, "AskUserQuestion")]), (Said::Asks, 4_000));
        assert_eq!(said(&[uses(4, "ExitPlanMode")]), (Said::Asks, 4_000));
    }

    /// WHEN a subagent's row, a note of the program's own, a command or half a row comes last THEN
    /// the one before it decides.
    #[test]
    fn what_is_no_part_of_the_turn_says_nothing() {
        let mut side = uses(5, "Bash");
        side["isSidechain"] = json!(true);
        let mut meta = row("user", 6, json!({"content": "Caveat"}));
        meta["isMeta"] = json!(true);
        let queued = json!({"content": "Stop hook feedback:\n- [hook]: now the tests"});
        let mut hook = row("user", 3, queued);
        hook["isMeta"] = json!(true);
        assert_eq!(said(&[says(2, json!("end_turn")), hook]), (Said::Open, 3_000));
        let command = row("user", 7, json!({"content": "<command-name>/model</command-name>"}));
        // What the program fills in as it starts again behind a question.
        let asks = uses(3, "AskUserQuestion");
        let mut filled = says(8, json!("stop_sequence"));
        filled["message"]["model"] = json!("<synthetic>");
        assert_eq!(said(&[asks, filled.clone()]), (Said::Asks, 3_000));
        filled["isApiErrorMessage"] = json!(true);
        assert_eq!(said(&[uses(3, "Bash"), filled]), (Said::Over, 8_000));
        let rows = [says(2, json!("end_turn")), side, meta, command];
        let mut text: Vec<String> = rows.iter().map(Value::to_string).collect();
        text.push(r#"{"type":"user","timestamp":"1970-01-01T00:0"#.into());
        let record = claude(text.join("\n").as_bytes());
        assert_eq!(record, Record { said: Said::Over, at: 2_000 });
    }
}
