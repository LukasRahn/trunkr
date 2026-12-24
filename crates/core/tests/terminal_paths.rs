//! `terminal_paths` against the Electron app's own `terminal-paths.ts`: the generator's random
//! lines of output from `FIXTURE_SEED`, compared as JSON text with its answers, frozen as hashes in
//! `fixtures/terminal-paths-electron.json`.

mod common;

use common::{Rng, digest};
use std::path::{Path, PathBuf};

use manifold_core::terminal_paths::{
    TerminalPathMatch, find_terminal_paths, parse_terminal_path, path_link_hint,
    pick_non_overlapping, should_open_path_click, text_position,
};
use serde_json::{Value, json};

/// What lines of output are made of: paths of every kind and the things that look like them.
const PIECES: &[&str] = &[
    // paths
    "src/main/foo.ts",
    "C:\\x\\y.ts",
    "C:/x/y.ts",
    "c:\\Users\\a b\\x.ts",
    "/etc/hosts",
    "/model",
    "/a/b",
    "~/x",
    "~\\x.md",
    "./Makefile",
    "../a/b",
    ".\\b",
    "package.json",
    "Cargo.toml",
    "src/Makefile",
    "dir/",
    ".",
    "..",
    "a/..",
    "a/.",
    "x.TS",
    "y.123",
    "z.a1",
    "a.b-c_d",
    "file.thisextensionistoolong",
    "e.g.",
    "Node.js",
    "and/or",
    "1/2",
    "km/h",
    "10.0.0.1",
    "0.52.0",
    "$HOME/x.sh",
    "a,b.ts",
    "x.",
    "@",
    "@src/a.ts",
    "@@x.ts",
    "~",
    "~x.ts",
    "...",
    "a..b.c",
    // positions
    ":12",
    ":12:5",
    ":0",
    ":0:3",
    ":12345678",
    ":1234567:7654321",
    "(3,4)",
    "(3, 4)",
    "(3,  4)",
    "(12)",
    "(0,0)",
    "::5",
    "(1234567,1)",
    "(12345678)",
    ":007",
    // quotes, brackets, punctuation
    "\"",
    "'",
    "`",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "=",
    ":",
    ",",
    ";",
    ".",
    "!",
    "?",
    "|",
    "<",
    ">",
    // urls, UNC and device paths, streams, schemes
    "https://host/src/foo.ts",
    "file:///C:/x/y.ts",
    "x://",
    "a+b.c-d://q",
    "abcdefghijklmnopqrstuvwxyzabcdefgh://x",
    "ftp:/x.ts",
    "\\\\server\\share\\x.ts",
    "\\\\?\\C:\\x.ts",
    "\\\\.\\pipe\\x",
    "//host/x.ts",
    "C:x.ts",
    "a.txt:stream",
    "mailto:x@y.z",
    // globs
    "*.ts",
    "a?.ts",
    "a|b.ts",
    // spaces of every kind, unicode, control characters
    " ",
    " ",
    " ",
    "  ",
    "\t",
    "\u{a0}",
    "\u{3000}",
    "\u{feff}",
    "\u{2028}",
    "\u{e4}",
    "\u{1f600}",
    "\u{65e5}\u{672c}.md",
    "\u{200b}",
    "\u{1}",
    "\u{7f}",
];

fn line(r: &mut Rng) -> String {
    let mut text: String = (0..r.below(14)).map(|_| r.pick(PIECES)).collect();
    if r.chance(3) {
        // Past every length cap: a deep path, a long quoted span.
        let deep = "a/".repeat(500 + r.below(100));
        text.push_str(&format!(" {deep}x.ts \"{}\"", "y".repeat(1000 + r.below(60))));
    }
    text
}

fn random_case(r: &mut Rng) -> Value {
    match r.below(20) {
        0..=12 => json!({"fn": "find", "text": line(r)}),
        13 | 14 => json!({"fn": "parse", "text": line(r)}),
        15 | 16 => json!({"fn": "pick", "text": line(r)}),
        17 => {
            let text = (0..r.below(5)).map(|_| line(r)).collect::<Vec<_>>().join("\n");
            json!({"fn": "pos", "text": text, "line": r.below(7), "col": r.below(12)})
        }
        18 => json!({"fn": "click", "button": r.below(3), "clicks": r.below(4),
            "local": r.chance(50), "selection": r.chance(50)}),
        _ => json!({"fn": "hint", "plain": r.chance(50), "mac": r.chance(50)}),
    }
}

/// Corners the generator rarely reaches.
fn fixed_cases() -> Vec<Value> {
    [
        "\"my file.ts\" and 'a b.md' and `c d.rs`",
        "x\"my file.ts\"y",
        "(\"a(\"a(\"a(\"a(\"a(\"a",
        "see https://host/a.ts:3 and a.ts:3",
        "\u{1f600} src/\u{1f600}.ts:4:2",
        "@src/a.ts:7!",
        // An opening quote needs a word boundary before it.
        "x\"my file.ts\" end",
        // One start, two ends: the longer comes first.
        "\"src/a.ts b.ts\"",
        "(\"src/a.ts b.ts\")",
    ]
    .iter()
    .map(|t| json!({"fn": "find", "text": t}))
    // A quoted span longer than the cap is skipped even where its path alone would fit.
    .chain(std::iter::once(json!({"fn": "find", "text":
        format!("\"a b/{}x.ts:1234567:7654321\"", "c/".repeat(506))})))
    .collect()
}

fn cases(seed: u64, count: usize) -> Vec<Value> {
    let mut r = Rng(seed | 1);
    let random = (0..count).map(|_| random_case(&mut r));
    fixed_cases().into_iter().chain(random).collect()
}

/// A match as Electron's object: `{path, start, end}` and the position after it, where it has one.
fn matched(m: &TerminalPathMatch) -> Value {
    let mut v = json!({"path": m.path, "start": m.start, "end": m.end});
    if let Some(line) = m.line {
        v["line"] = line.into();
    }
    if let Some(col) = m.col {
        v["col"] = col.into();
    }
    v
}

/// One case through the native code, as JSON.stringify writes the answer.
fn run(c: &Value) -> String {
    let s = |key: &str| c[key].as_str().unwrap();
    let n = |key: &str| c[key].as_u64().unwrap();
    let b = |key: &str| c[key].as_bool().unwrap();
    let out = match s("fn") {
        "find" => Value::Array(find_terminal_paths(s("text")).iter().map(matched).collect()),
        "parse" => parse_terminal_path(s("text")).map_or(Value::Null, |p| {
            let mut v = json!({"path": p.path});
            if let Some(line) = p.line {
                v["line"] = line.into();
            }
            if let Some(col) = p.col {
                v["col"] = col.into();
            }
            v
        }),
        "pick" => {
            let all = find_terminal_paths(s("text"));
            Value::Array(pick_non_overlapping(&all).iter().map(matched).collect())
        }
        "pos" => {
            let (offset, index) = text_position(s("text"), n("line") as u32, n("col") as u32);
            json!({"offset": offset, "lineIndex": index})
        }
        "click" => json!(should_open_path_click(
            n("button") as u8,
            n("clicks") as u32,
            b("local"),
            b("selection")
        )),
        "hint" => json!(path_link_hint(b("plain"), b("mac"))),
        other => panic!("unknown fn {other}"),
    };
    serde_json::to_string(&out).unwrap()
}

fn compare(cases: &[Value], electron: &[String], hashed: bool) {
    assert_eq!(cases.len(), electron.len());
    let mut differ = 0;
    for (case, want) in cases.iter().zip(electron) {
        let text = run(case);
        let got = if hashed { digest(&text) } else { text.clone() };
        if &got != want {
            differ += 1;
            if differ <= 5 {
                eprintln!("{case}\n--- native:\n{text}\n--- electron:\n{want}\n");
            }
        }
    }
    assert_eq!(differ, 0, "{differ} of {} cases differ from Electron", cases.len());
}

const FIXTURE_SEED: u64 = 0x1370_0028;
const FIXTURE_CASES: usize = 4000;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal-paths-electron.json")
}

#[test]
fn every_line_is_read_as_electron_reads_it() {
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    let cases = cases(FIXTURE_SEED, FIXTURE_CASES);
    assert_eq!(
        frozen["cases"].as_str(),
        Some(digest(&serde_json::to_string(&cases).unwrap()).as_str()),
        "the generator changed: its cases no longer match the frozen answers"
    );
    let answers: Vec<String> = serde_json::from_value(frozen["answers"].clone()).unwrap();
    compare(&cases, &answers, true);
}
