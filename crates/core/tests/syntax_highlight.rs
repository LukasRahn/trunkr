//! The Files editor's highlighting against Electron's own golden file
//! (`src/shared/__golden__/syntax-highlight.json` at 1d9af70f, copied to
//! `fixtures/syntax-highlight-electron.json`): every sample in its own language as Electron's HTML,
//! every sample in every language and a ~100 KB document per language as SHA-256 of that HTML.
//!
//! The samples themselves are read back out of the golden HTML: with the spans stripped and `&`,
//! `<`, `>` unescaped, Electron's output is its input (the overlay's one invariant).

use std::path::Path;

use manifold_core::syntax::{Lang, Token, highlight};
use serde_json::Value;
use sha2::{Digest, Sha256};

const LANGS: [(&str, Lang); 12] = [
    ("js", Lang::Js),
    ("ts", Lang::Ts),
    ("json", Lang::Json),
    ("python", Lang::Python),
    ("shell", Lang::Shell),
    ("css", Lang::Css),
    ("html", Lang::Html),
    ("markdown", Lang::Markdown),
    ("yaml", Lang::Yaml),
    ("ini", Lang::Ini),
    ("generic", Lang::Generic),
    ("plain", Lang::Plain),
];

/// Each sample's own language, as Electron's `CORPUS` has it.
const CORPUS: [(&str, &str); 21] = [
    ("js-all", "js"),
    ("ts-all", "ts"),
    ("json-all", "json"),
    ("python-all", "python"),
    ("shell-all", "shell"),
    ("css-all", "css"),
    ("html-all", "html"),
    ("html-edge", "html"),
    ("html-comment-dashes", "html"),
    ("shell-dead-zone-ends-at-eol", "shell"),
    ("markdown-all", "markdown"),
    ("markdown-crlf", "markdown"),
    ("yaml-all", "yaml"),
    ("ini-all", "ini"),
    ("generic-all", "generic"),
    ("quotes-and-markup", "plain"),
    ("crlf-mixed", "plain"),
    ("unicode", "plain"),
    ("empty", "plain"),
    ("whitespace", "plain"),
    ("long-line", "plain"),
];

/// The sample each language's ~100 KB document is built from (`BIG_SOURCE`).
const BIG_SOURCE: [(&str, &str); 12] = [
    ("js", "js-all"),
    ("ts", "ts-all"),
    ("json", "json-all"),
    ("python", "python-all"),
    ("shell", "shell-all"),
    ("css", "css-all"),
    ("html", "html-all"),
    ("markdown", "markdown-all"),
    ("yaml", "yaml-all"),
    ("ini", "ini-all"),
    ("generic", "generic-all"),
    ("plain", "quotes-and-markup"),
];

fn golden() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/syntax-highlight-electron.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn lang(name: &str) -> Lang {
    LANGS.iter().find(|(n, _)| *n == name).unwrap().1
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The tokens as Electron's overlay HTML (`span`, `esc`).
fn render(code: &str, tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for t in tokens {
        assert!(t.range.start >= at && t.range.end > t.range.start, "{t:?} after {at}");
        out += &esc(&code[at..t.range.start]);
        let text = esc(&code[t.range.clone()]);
        out += &format!("<span class=\"tk-{}\">{text}</span>", t.kind.name());
        at = t.range.end;
    }
    out + &esc(&code[at..])
}

fn html(code: &str, lang: Lang) -> String {
    render(code, &highlight(code, lang))
}

/// Electron's output with the spans taken out and `&amp;`, `&lt;`, `&gt;` read back: its input.
fn source(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        text += &rest[..lt];
        rest = &rest[lt + rest[lt..].find('>').unwrap() + 1..];
    }
    text += rest;
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(amp) = rest.find('&') {
        out += &rest[..amp];
        let (entity, ch) = [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>')]
            .into_iter()
            .find(|(e, _)| rest[amp..].starts_with(*e))
            .unwrap();
        out.push(ch);
        rest = &rest[amp + entity.len()..];
    }
    out + rest
}

fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn sample(golden: &Value, name: &str) -> String {
    source(golden["own"][name].as_str().unwrap())
}

#[test]
fn the_pinned_corpus_is_the_one_tested() {
    let golden = golden();
    let own = golden["own"].as_object().unwrap();
    let mut own: Vec<&str> = own.keys().map(String::as_str).collect();
    own.sort();
    let mut ours: Vec<&str> = CORPUS.iter().map(|(n, _)| *n).collect();
    ours.sort();
    assert_eq!(own, ours);
    assert_eq!(golden["cross"].as_object().unwrap().len(), CORPUS.len() * LANGS.len());
    assert_eq!(golden["big"].as_object().unwrap().len(), LANGS.len());
    // The samples came back whole: a few of them by hand.
    assert_eq!(sample(&golden, "html-edge"), "<\n< >\n<a\n<a b=\"c\"\n<?pi\n<!x");
    assert_eq!(sample(&golden, "empty"), "");
    assert!(sample(&golden, "unicode").contains('\u{1F600}'));
}

#[test]
fn every_sample_in_its_own_language_is_electrons_html() {
    let golden = golden();
    for (name, lang_name) in CORPUS {
        let code = sample(&golden, name);
        assert_eq!(html(&code, lang(lang_name)), golden["own"][name].as_str().unwrap(), "{name}");
    }
}

#[test]
fn every_sample_in_every_language_is_electrons_html() {
    let golden = golden();
    let mut differ = Vec::new();
    for (name, _) in CORPUS {
        let code = sample(&golden, name);
        for (lang_name, lang) in LANGS {
            let key = format!("{name}|{lang_name}");
            if sha(&html(&code, lang)) != golden["cross"][&key].as_str().unwrap() {
                differ.push(key);
            }
        }
    }
    assert!(differ.is_empty(), "{differ:?}");
}

#[test]
fn a_100_kb_document_per_language_is_electrons_html() {
    let golden = golden();
    let mut differ = Vec::new();
    for (lang_name, from) in BIG_SOURCE {
        let unit = sample(&golden, from) + "\n";
        // Electron cuts at 100 000 UTF-16 units; these samples are ASCII, so bytes.
        assert!(unit.is_ascii(), "{from}");
        let big = unit.repeat(100_000_usize.div_ceil(unit.len()))[..100_000].to_string();
        if sha(&html(&big, lang(lang_name))) != golden["big"][lang_name].as_str().unwrap() {
            differ.push(lang_name);
        }
    }
    assert!(differ.is_empty(), "{differ:?}");
}
