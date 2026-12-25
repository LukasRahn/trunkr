//! The app is Trunkr. Its former name stands in `names.rs` alone, for what is still stored or said
//! under it, and in the few places below: this looks through the sources, their file names too.

use std::fs;
use std::path::{Path, PathBuf};

/// The former name, in two parts, so this file does not say it.
const OLD: &str = concat!("mani", "fold");

/// Where every stored name is.
const NAMES: &str = "crates/core/src/names.rs";

/// What is looked through, besides the files at the top.
const FOLDERS: &[&str] =
    &[".config", ".github", "assets", "bench", "ci", "crates", "docs", "scripts", "vendor"];

/// The words a file may still say, `~` for the former name, in any case. Keep it short: a word
/// that is no longer there fails too.
const ALLOWED: &[(&str, &[&str])] = &[
    // The releases' repository, which the installed app's updates come from.
    ("README.md", &["~-releases"]),
    ("ci/installer/electron-builder.yml", &["~-releases"]),
    ("crates/update/src/feed.rs", &["~-releases"]),
    // The older app's program, which the setup asks to close; `takeover.test.mjs` holds it to
    // `names.rs`.
    ("ci/installer/build/installer.nsh", &["\"~\""]),
    // That app's own signed feed, carried on as it is.
    ("ci/installer/older-app/latest-mac.yml", &["~-0.63.0-universal.dmg"]),
    // Scripts that run in the agents, out of reach of a Rust constant, and answer for a pane from
    // under the former name; a test holds them to `names.rs` (`trunkr_pulse`).
    ("crates/pulse/hook.cjs", &["777;~;", "~-pulse", "~_", "called ~"]),
    ("crates/pulse/hook.test.mjs", &["~-pulse", "~_", "|~)_", "'~'"]),
    ("crates/pulse/opencode-plugin.js", &["777;~;", "~-pulse", "~_", "called ~"]),
    ("crates/pulse/opencode-plugin.test.mjs", &["777;~;", "~_"]),
    // Signed data: another word breaks the signature.
    ("crates/app/testdata/gallery-lists.json", &["~-gallery"]),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if !path.is_dir() {
            out.push(path);
        } else if !path.ends_with("node_modules") {
            files(&path, out);
        }
    }
}

/// Every file to look at, as its path from the root with `/`.
fn sources() -> Vec<String> {
    let root = root();
    let mut all: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        // A worktree's `.git` is a file with the path of its repository.
        .filter(|path| path.is_file() && !path.ends_with(".git"))
        .collect();
    for folder in FOLDERS {
        files(&root.join(folder), &mut all);
    }
    let mut all: Vec<String> = all
        .iter()
        .map(|path| path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
        .filter(|path| path != NAMES)
        .collect();
    all.sort();
    all
}

/// The file's text in lower case; a picture's bytes as they come.
fn text(rel: &str) -> String {
    let bytes = fs::read(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    String::from_utf8_lossy(&bytes).to_ascii_lowercase()
}

#[test]
fn only_names_rs_says_the_former_name() {
    let mut found = Vec::new();
    for rel in sources() {
        if rel.to_ascii_lowercase().contains(OLD) {
            found.push(format!("{rel}: its name"));
        }
        let mut text = text(&rel);
        for word in ALLOWED.iter().filter(|(file, _)| *file == rel).flat_map(|(_, words)| *words) {
            text = text.replace(&word.replace('~', OLD), "");
        }
        for (n, line) in text.lines().enumerate().filter(|(_, line)| line.contains(OLD)) {
            let line: String = line.trim().chars().take(120).collect();
            found.push(format!("{rel}:{}: {line}", n + 1));
        }
    }
    assert!(
        found.is_empty(),
        "the app is Trunkr; a name it stores or says to another program belongs into {NAMES}:\n{}",
        found.join("\n")
    );
}

#[test]
fn every_allowed_word_is_still_there() {
    for (file, words) in ALLOWED {
        let text = text(file);
        for word in *words {
            let word = word.replace('~', OLD);
            assert!(text.contains(&word), "{file} no longer says {word}: drop it from ALLOWED");
        }
    }
}
