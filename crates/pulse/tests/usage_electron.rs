//! The 30-day token total (`manifold_pulse::usage`) against the Electron app's own reader: the
//! random transcript trees and timestamp strings of `FIXTURE_SEED`, against its answers frozen in
//! `fixtures/usage-electron.json` (made in UTC, so it runs anywhere).
//!
//! The generator writes what Claude Code writes and what can go wrong around it: copied turns
//! (always the same line, as Claude Code copies it), subagent files, corrupt and empty lines, a
//! `cost-state` line, the word `usage` in plain text or escaped as a key, a lone surrogate, odd
//! counts, every timestamp
//! form the reader takes, CRLF, a BOM, odd file and folder names, roots that are missing or named
//! twice, and days on both sides of the 30-day line. Counts are whole numbers, as real ones are, so
//! the order of the sums cannot change a total.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chrono::{TimeZone, Utc};
use manifold_pulse::usage::{Transcripts, date_parse, month_tokens};
use serde_json::{Value, json};

const FIXTURE_SEED: u64 = 0x5eed_2026_0921;
const FIXTURE_CASES: usize = 200;
const FIXTURE_DATES: usize = 400;
/// 2026-09-21T14:13:20Z, and up to ten days after it.
const BASE_NOW: u64 = 1_790_000_000_000;
const DAY: u64 = 86_400_000;

/// xorshift64*: the same trees from the same seed, on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }

    fn hex(&mut self, n: usize) -> String {
        (0..n).map(|_| char::from_digit(self.below(16) as u32, 16).unwrap()).collect()
    }
}

/// A moment as one of the timestamp forms the reader takes. `local` forms (no offset) are read in
/// the time zone the comparison runs in.
fn stamp(rng: &mut Rng, ms: u64) -> String {
    let t = Utc.timestamp_millis_opt(ms as i64).unwrap();
    match rng.below(20) {
        0 => t.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        1 => t.format("%Y-%m-%dT%H:%MZ").to_string(),
        2 => t.format("%Y-%m-%d").to_string(),
        3 => t.format("%Y-%m-%dt%H:%M:%S%.3fz").to_string(),
        4 => t.format("%Y-%m-%d %H:%M:%S%.3fZ").to_string(),
        5 => {
            let off = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
            t.with_timezone(&off).format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
        }
        6 => {
            let off = chrono::FixedOffset::west_opt(5 * 3600 + 1800).unwrap();
            t.with_timezone(&off).format("%Y-%m-%dT%H:%M:%S%z").to_string()
        }
        7 => t.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        8 => format!("{}.{}Z", t.format("%Y-%m-%dT%H:%M:%S"), t.timestamp_subsec_millis() / 100),
        9 => t.format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
        _ => t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    }
}

/// One count field: mostly a count, sometimes what a reader must take as 0.
fn count(rng: &mut Rng) -> String {
    match rng.below(50) {
        0 => "\"12\"".into(),
        1 => "null".into(),
        2 => "1e400".into(),
        3 => format!("-{}", rng.below(500)),
        4 => "true".into(),
        _ => rng.below(60_000).to_string(),
    }
}

/// A `message.usage` line as JSON text (written by hand: a lone surrogate and `1e400` are not
/// something serde writes).
fn usage_line(rng: &mut Rng, id: &str, now: u64) -> String {
    // Days on both sides of the 30-day line, the hours around it more often.
    let back = if rng.chance(25) {
        30 * DAY - 6 * 3_600_000 + rng.below(12 * 3_600_000)
    } else {
        rng.below(40 * DAY)
    };
    let at = now - back + rng.below(DAY / 2);
    let mut fields = Vec::new();
    match rng.below(40) {
        0 => {}
        1 => fields.push("\"timestamp\":\"yesterday\"".to_owned()),
        2 => fields.push(format!("\"timestamp\":{at}")),
        _ => fields.push(format!("\"timestamp\":\"{}\"", stamp(rng, at))),
    }
    let names =
        ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"];
    let mut counts = Vec::new();
    for name in names {
        if !rng.chance(5) {
            counts.push(format!("\"{name}\":{}", count(rng)));
        }
    }
    let usage = match rng.below(50) {
        0 => "[1,2]".to_owned(),
        1 => "null".to_owned(),
        2 => "\"none\"".to_owned(),
        _ => format!("{{{}}}", counts.join(",")),
    };
    let content = match rng.below(10) {
        0 => ",\"content\":\"cut \\ud83d here\"",
        1 => ",\"content\":\"the word \\\"usage\\\" in text\"",
        _ => "",
    };
    let message = match rng.below(30) {
        0 => format!("{{\"usage\":{usage}{content}}}"),
        1 => format!("{{\"id\":\"\",\"usage\":{usage}}}"),
        2 => format!("{{\"id\":7,\"usage\":{usage}}}"),
        // The key escaped: JSON's `usage`, but not the text Electron looks for before parsing.
        3 => format!("{{\"id\":\"{id}\",\"us\\u0061ge\":{usage}}}"),
        _ => format!("{{\"id\":\"{id}\",\"model\":\"claude-x\",\"usage\":{usage}{content}}}"),
    };
    let request =
        if rng.chance(20) { format!(",\"requestId\":\"req_{id}\"") } else { String::new() };
    fields.push(format!("\"message\":{message}{request}"));
    format!("{{{}}}", fields.join(","))
}

/// A line that is not a usage record, or not only one.
fn other_line(rng: &mut Rng, now: u64) -> String {
    match rng.below(9) {
        0 => "{not json".into(),
        1 => String::new(),
        2 => "null".into(),
        3 => "[\"usage\"]".into(),
        4 => r#"{"type":"user","message":{"content":"how is my \"usage\" today?"}}"#.into(),
        5 => r#"{"type":"cost-state","sessionId":"s","totalCostUSD":1.25,"modelUsage":{"claude-x[1m]":{"costUSD":1.25}}}"#.into(),
        6 | 7 => {
            let (id, back) = (rng.hex(4), rng.below(5 * DAY));
            let at = stamp(rng, now - back);
            if rng.chance(50) {
                format!(
                    r#"{{"type":"cost-state","totalCostUSD":0,"modelUsage":{{}},"message":{{"id":"hollow{id}","usage":{{"input_tokens":3}}}},"timestamp":"{at}"}}"#
                )
            } else {
                format!(
                    r#"{{"type":"cost-state","totalCostUSD":2,"modelUsage":[1],"message":{{"id":"paid{id}","usage":{{"input_tokens":5}}}},"timestamp":"{at}"}}"#
                )
            }
        }
        _ => "{\"message\":{\"usage\":{\"input_tokens\":1}}}".into(),
    }
}

/// A transcript: new turns, copies of earlier ones (the same line), and the rest.
fn transcript(rng: &mut Rng, pool: &mut Vec<String>, now: u64) -> String {
    let mut lines = Vec::new();
    for _ in 0..rng.below(9) {
        let line = if !pool.is_empty() && rng.chance(35) {
            pool[rng.below(pool.len() as u64) as usize].clone()
        } else if rng.chance(80) {
            let id = format!("msg_{}", rng.hex(6));
            let line = usage_line(rng, &id, now);
            pool.push(line.clone());
            line
        } else {
            other_line(rng, now)
        };
        lines.push(line);
    }
    let eol = if rng.chance(15) { "\r\n" } else { "\n" };
    let mut text = lines.join(eol);
    if rng.chance(30) {
        text.push_str(eol);
    }
    if rng.chance(5) {
        text.insert(0, '\u{feff}');
    }
    text
}

struct Case {
    roots: Vec<(String, PathBuf)>,
    now: u64,
}

/// One case's tree under `dir`.
fn case(rng: &mut Rng, dir: &Path) -> Case {
    let now = BASE_NOW + rng.below(10 * DAY);
    let mut pool = Vec::new();
    let mut roots = Vec::new();
    for r in 0..1 + rng.below(3) {
        let id = if r == 0 { "default".to_owned() } else { format!("acc-{r}") };
        let root = dir.join(format!("root{r}"));
        roots.push((id, root.clone()));
        if rng.chance(10) {
            continue; // a profile without any folder
        }
        let projects = root.join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        if rng.chance(10) {
            std::fs::write(projects.join("stray.txt"), "x").unwrap();
        }
        for _ in 0..rng.below(4) {
            let name = match rng.below(6) {
                0 => "\u{dc}n\u{ef}code".to_owned(),
                1 => "p.jsonl".to_owned(),
                _ => format!("C--code-{}", rng.hex(3)),
            };
            let project = projects.join(name);
            std::fs::create_dir_all(&project).unwrap();
            for _ in 0..rng.below(5) {
                let stem = rng.hex(8);
                let ext = if rng.chance(10) { ".JSONL" } else { ".jsonl" };
                match rng.below(20) {
                    0 => std::fs::write(project.join(format!("{stem}.txt")), "x").unwrap(),
                    1 => std::fs::create_dir_all(project.join(format!("{stem}{ext}"))).unwrap(),
                    _ => {
                        let text = transcript(rng, &mut pool, now);
                        std::fs::write(project.join(format!("{stem}{ext}")), text).unwrap();
                    }
                }
                if rng.chance(30) {
                    let subagents = project.join(&stem).join("subagents");
                    std::fs::create_dir_all(&subagents).unwrap();
                    for _ in 0..1 + rng.below(2) {
                        let text = transcript(rng, &mut pool, now);
                        let agent = format!("agent-{}{ext}", rng.hex(5));
                        std::fs::write(subagents.join(agent), text).unwrap();
                    }
                }
            }
        }
    }
    if rng.chance(15) {
        // The first folder again, spelled differently.
        roots.push(("again".to_owned(), dir.join("root0").join("projects").join("..")));
    }
    if rng.chance(10) {
        roots.push(("gone".to_owned(), dir.join("nowhere")));
    }
    Case { roots, now }
}

/// Timestamp strings around the edges of the grammar: every form, days past a month's end, 24:00.
fn dates(rng: &mut Rng, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| {
            let ms = BASE_NOW - rng.below(400 * DAY);
            match rng.below(6) {
                0 => {
                    let (y, m, d) = (2020 + rng.below(8), 1 + rng.below(12), 1 + rng.below(31));
                    let (h, mi) = (rng.below(25), rng.below(60));
                    let sep = rng.pick(&["T", "t", " "]);
                    let end = rng.pick(&["Z", "z", "+01:00", "-0930", ""]);
                    format!("{y:04}-{m:02}-{d:02}{sep}{h:02}:{mi:02}{end}")
                }
                1 => format!("{:04}-{:02}", 2020 + rng.below(8), 1 + rng.below(12)),
                2 => format!("{:04}", 1970 + rng.below(60)),
                _ => stamp(rng, ms),
            }
        })
        .collect()
}

fn cases(seed: u64, n: usize, dir: &Path) -> (Vec<Case>, Vec<String>) {
    let mut rng = Rng(seed.max(1));
    let cases = (0..n).map(|i| case(&mut rng, &dir.join(format!("case{i}")))).collect();
    (cases, dates(&mut rng, FIXTURE_DATES))
}

fn ours<Tz: TimeZone>(cases: &[Case], dates: &[String], zone: &Tz) -> Value {
    let never = AtomicBool::new(false);
    let total =
        |c: &Case| month_tokens(&c.roots, c.now as f64, zone, &never, &mut Transcripts::default());
    let totals: Vec<f64> = cases.iter().map(|c| total(c).unwrap()).collect();
    let dates: Vec<Option<f64>> = dates.iter().map(|d| date_parse(d, zone)).collect();
    json!({"totals": totals, "dates": dates})
}

/// Every difference, with what it was about.
fn compare(theirs: &Value, ours: &Value, dates: &[String]) {
    let mut wrong = Vec::new();
    let (t, o) = (theirs["totals"].as_array().unwrap(), ours["totals"].as_array().unwrap());
    assert_eq!(t.len(), o.len());
    for (i, (a, b)) in t.iter().zip(o).enumerate() {
        if a.as_f64() != b.as_f64() {
            wrong.push(format!("case {i}: Electron {a}, ours {b}"));
        }
    }
    let (t, o) = (theirs["dates"].as_array().unwrap(), ours["dates"].as_array().unwrap());
    for (i, (a, b)) in t.iter().zip(o).enumerate() {
        if a.as_f64() != b.as_f64() {
            wrong.push(format!("date {:?}: Electron {a}, ours {b}", dates[i]));
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/usage-electron.json")
}

#[test]
fn the_fixture_cases_read_as_electron_read_them() {
    let dir = tempfile::tempdir().unwrap();
    let (cases, dates) = cases(FIXTURE_SEED, FIXTURE_CASES, dir.path());
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    assert_eq!(frozen["seed"], FIXTURE_SEED, "the fixture is of another seed");
    compare(&frozen, &ours(&cases, &dates, &Utc), &dates);
    // The trees are not empty: a generator that wrote nothing would agree with anything.
    let counted = frozen["totals"].as_array().unwrap().iter().filter(|t| t.as_f64() > Some(0.0));
    assert!(counted.count() > FIXTURE_CASES / 2);
}
