//! A Memory note's Markdown against the Electron app's own renderer (`shared/markdown.ts`): the
//! random notes from `FIXTURE_SEED`, their blocks and styled runs compared as JSON text with its
//! answers, frozen as hashes in `fixtures/markdown-electron.json`.

use std::path::{Path, PathBuf};

use manifold_core::markdown::{Block, Link, Rich, parse};
use serde_json::json;
use sha2::{Digest, Sha256};

/// xorshift64*: the same notes from the same seed, on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// What a note is made of: every delimiter the renderer reads, at line starts and inside lines,
/// the line breaks, spaces of every kind, HTML's special characters, and plain words.
const PIECES: &[&str] = &[
    "**",
    "*",
    "***",
    "`",
    "``",
    "[[",
    "]]",
    "[",
    "]",
    "(",
    ")",
    "|",
    "](",
    "](http://x.y/a*b)",
    "https://e.com/p?q=1&r=2",
    "javascript:alert(1)",
    "mailto:a@b",
    "/rel",
    "#frag",
    "x:y",
    "a",
    "b c",
    "word",
    " ",
    "  ",
    "\t",
    "\u{a0}",
    "\u{3000}",
    "\n",
    "\n",
    "\n\n",
    "\r\n",
    "\r",
    "\u{2028}",
    "# ",
    "## ",
    "###### ",
    "####### ",
    "#",
    "- ",
    "* ",
    "1. ",
    "12. ",
    "1.",
    "> ",
    ">",
    "---",
    "***",
    "- - -",
    "```",
    "```js",
    "&",
    "<b>",
    "\"",
    "'",
    "\u{e9}",
    "\u{1f600}",
    "\u{0}",
    "\u{1}",
    "_",
    "~",
    "null",
];

fn note(r: &mut Rng) -> String {
    (0..r.below(24) + 1).map(|_| PIECES[r.below(PIECES.len())]).collect()
}

fn notes(seed: u64, count: usize) -> Vec<String> {
    let mut r = Rng(seed);
    (0..count).map(|_| note(&mut r)).collect()
}

/// A text's runs in the harness's form: `[text, flags]`, flags `b i c` then `u=` or `n=`.
fn runs(r: &Rich) -> serde_json::Value {
    let mut out: Vec<(String, String)> = Vec::new();
    for run in &r.runs {
        let mut flags = String::new();
        for (on, f) in [(run.bold, 'b'), (run.italic, 'i'), (run.code, 'c')] {
            if on {
                flags.push(f);
            }
        }
        match &run.link {
            Some(Link::Url(u)) => flags.push_str(&format!("u={u}")),
            Some(Link::Note(n)) => flags.push_str(&format!("n={n}")),
            None => {}
        }
        let text = &r.text[run.range.clone()];
        match out.last_mut() {
            Some((last, f)) if *f == flags => last.push_str(text),
            _ => out.push((text.to_owned(), flags)),
        }
    }
    json!(out.into_iter().map(|(t, f)| json!([t, f])).collect::<Vec<_>>())
}

/// The native answer as the harness writes Electron's: JSON with the keys in its order.
fn native(md: &str) -> String {
    let blocks: Vec<String> = parse(md)
        .iter()
        .map(|b| match b {
            Block::Code(code) => format!("{{\"code\":{}}}", json!(code)),
            Block::Heading { level, text } => format!("{{\"h\":{level},\"runs\":{}}}", runs(text)),
            Block::Rule => "{\"hr\":true}".to_owned(),
            Block::Para(r) => format!("{{\"p\":{}}}", runs(r)),
            Block::Quote(r) => format!("{{\"q\":{}}}", runs(r)),
            Block::List { ordered, items } => {
                let items: Vec<String> = items.iter().map(|i| runs(i).to_string()).collect();
                let kind = if *ordered { "ol" } else { "ul" };
                format!("{{\"list\":\"{kind}\",\"items\":[{}]}}", items.join(","))
            }
        })
        .collect();
    format!("[{}]", blocks.join(","))
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Compares, skipping what the harness could not say ("skip": a code span in a link's target).
fn compare(notes: &[String], electron: &[String], hashed: bool) {
    assert_eq!(notes.len(), electron.len());
    let skip = if hashed { digest("skip") } else { "skip".to_owned() };
    let (mut differ, mut skipped) = (0, 0);
    for (md, want) in notes.iter().zip(electron) {
        if *want == skip {
            skipped += 1;
            continue;
        }
        let text = native(md);
        let got = if hashed { digest(&text) } else { text.clone() };
        if &got != want {
            differ += 1;
            if differ <= 8 {
                eprintln!("{md:?}\n  native:   {text}\n  electron: {want}");
            }
        }
    }
    assert!(skipped * 10 < notes.len(), "{skipped} of {} skipped", notes.len());
    assert_eq!(differ, 0, "{differ} of {} notes differ from Electron", notes.len());
}

const FIXTURE_SEED: u64 = 0x1710_0001;
const FIXTURE_NOTES: usize = 3000;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/markdown-electron.json")
}

#[test]
fn notes_read_as_electron_reads_them() {
    let frozen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    let notes = notes(FIXTURE_SEED, FIXTURE_NOTES);
    assert_eq!(
        frozen["notes"].as_str(),
        Some(digest(&serde_json::to_string(&notes).unwrap()).as_str()),
        "the generator changed: its cases no longer match the frozen answers"
    );
    let answers: Vec<String> = serde_json::from_value(frozen["answers"].clone()).unwrap();
    compare(&notes, &answers, true);
}
