//! The web links of terminal output against the Electron app's own rules (`@xterm/addon-web-links`
//! 0.12.0 inside Electron 43): the random lines from `FIXTURE_SEED`, compared as JSON text with
//! its answers, frozen as hashes in `fixtures/web-links-electron.json`.

mod common;

use common::{Rng, digest};
use std::path::{Path, PathBuf};

use manifold_core::links::find_urls;
use serde_json::json;

/// Pieces a link and the text around it are made of: schemes in every spelling, hosts of every
/// kind the URL parser rewrites, ports, users, the characters the regex stops or ends at, spaces
/// of every kind, non-ASCII.
const PIECES: &[&str] = &[
    "http://",
    "https://",
    "HTTP://",
    "HTTPS://",
    "Http://",
    "hTTps://",
    "ftp://",
    "http:/",
    "example.com",
    "a.b",
    "x",
    "localhost",
    "EXAMPLE.ORG",
    "sub.domain.co.uk",
    "127.0.0.1",
    "127.1",
    "0x7f.0.0.1",
    "010.0.0.1",
    "1.2.3.4.5",
    "256.0.0.1",
    "4294967295",
    "0",
    "[::1]",
    "[0:0::1]",
    "m\u{fc}nchen.de",
    "xn--mnchen-3ya.de",
    "%41",
    "-",
    "_",
    "~",
    ":8080",
    ":80",
    ":443",
    ":0080",
    ":",
    ":99999",
    ":x",
    "user@",
    "user:pw@",
    ":pw@",
    "u;x@",
    "a@b@",
    "/",
    "/path",
    "/a/b.c",
    "?q=1",
    "&b=2",
    "#frag",
    "=",
    "+",
    "$",
    ";",
    "@",
    ")",
    "(",
    "]",
    "[",
    "}",
    "{",
    ".",
    ",",
    "!",
    "?",
    "*",
    "'",
    "\"",
    "`",
    "^",
    "|",
    "\\",
    "<",
    ">",
    " ",
    "\t",
    "\u{a0}",
    "\u{85}",
    "\u{2028}",
    "\u{3000}",
    "\u{feff}",
    "\u{200b}",
    "\u{e4}",
    "\u{65e5}\u{672c}",
    "\u{1f600}",
    "e\u{301}",
    "\u{3a3}",
    "see ",
    "(see ",
    "text",
    "1",
    "%20",
    "%zz",
    "..",
    "...",
];

fn line(r: &mut Rng) -> String {
    (0..r.below(12) + 1).map(|_| PIECES[r.below(PIECES.len())]).collect()
}

fn lines(seed: u64, count: usize) -> Vec<String> {
    let mut r = Rng(seed);
    (0..count).map(|_| line(&mut r)).collect()
}

/// The native answer in the harness's form: `[utf16Index, text]` per link.
fn native(line: &str) -> String {
    let links: Vec<_> = find_urls(line)
        .into_iter()
        .map(|(start, text)| json!([line[..start].encode_utf16().count(), text]))
        .collect();
    serde_json::to_string(&links).unwrap()
}

fn compare(lines: &[String], electron: &[String], hashed: bool) {
    assert_eq!(lines.len(), electron.len());
    let mut differ = 0;
    for (line, want) in lines.iter().zip(electron) {
        let text = native(line);
        let got = if hashed { digest(&text) } else { text.clone() };
        if &got != want {
            differ += 1;
            if differ <= 8 {
                eprintln!("{line:?}\n  native:   {text}\n  electron: {want}");
            }
        }
    }
    assert_eq!(differ, 0, "{differ} of {} lines differ from Electron", lines.len());
}

const FIXTURE_SEED: u64 = 0x1370_0111;
const FIXTURE_LINES: usize = 3000;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web-links-electron.json")
}

#[test]
fn links_are_found_as_electron_finds_them() {
    let frozen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    let lines = lines(FIXTURE_SEED, FIXTURE_LINES);
    assert_eq!(
        frozen["lines"].as_str(),
        Some(digest(&serde_json::to_string(&lines).unwrap()).as_str()),
        "the generator changed: its cases no longer match the frozen answers"
    );
    let answers: Vec<String> = serde_json::from_value(frozen["answers"].clone()).unwrap();
    compare(&lines, &answers, true);
}
