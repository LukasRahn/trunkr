//! A new file git is to leave alone from now on: a line in the checkout's `.gitignore`.

use std::fs;
use std::io;
use std::path::Path;

use trunkr_config::atomic::write_atomic;

use crate::changes::{BAD_NAME, Entry};
use crate::run::Watch;
use crate::service::{Disk, Git, NOT_ON_A_SERVER, RepoAt};

/// A longer one is not written over.
const MAX: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ignore {
    /// This file, or this folder.
    One,
    /// Every file whose name ends as this one's.
    Kind,
}

/// The line of `.gitignore` for `path`. `None`: there is none.
pub fn line(path: &str, what: Ignore) -> Option<String> {
    // A line has no way to write these.
    if path.contains(char::is_control) || path.contains('\u{fffd}') {
        return None;
    }
    let plain = |text: &str| {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            if matches!(c, '*' | '?' | '[' | ']' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        // git drops blanks at the end.
        let end = out.trim_end_matches(' ').len();
        let blanks = out.len() - end;
        out.truncate(end);
        out + &"\\ ".repeat(blanks)
    };
    match what {
        Ignore::One => Some(format!("/{}", plain(path))),
        Ignore::Kind => {
            let name = path.rsplit('/').next().filter(|name| !name.is_empty())?;
            let (stem, ending) = name.rsplit_once('.')?;
            let whole = !stem.is_empty() && !ending.is_empty();
            whole.then(|| format!("*.{}", plain(ending)))
        }
    }
}

/// `text` with `line` at its end, in its own kind of line ends. `None`: it has that already.
fn with_line(text: &[u8], line: &str) -> Option<Vec<u8>> {
    let own = |old: &[u8]| old.strip_suffix(b"\r").unwrap_or(old) == line.as_bytes();
    if text.split(|b| *b == b'\n').any(own) {
        return None;
    }
    let end: &[u8] = if text.windows(2).any(|two| two == b"\r\n") { b"\r\n" } else { b"\n" };
    let mut out = text.to_vec();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.extend_from_slice(end);
    }
    out.extend_from_slice(line.as_bytes());
    out.extend_from_slice(end);
    Some(out)
}

impl Git {
    /// Has git ignore the new file `row` of the checkout `at`, or all of its kind. What of `rows` is
    /// staged already and falls under it is taken back: git goes on with a staged file whatever the
    /// line says. Answers the line.
    pub fn ignore(
        &self,
        at: &RepoAt,
        row: &Entry,
        what: Ignore,
        rows: &[Entry],
    ) -> Result<String, String> {
        self.gate(&at.root)?;
        if at.disk != Disk::Here {
            return Err(NOT_ON_A_SERVER.into());
        }
        if !row.is_uncommitted() {
            return Err("Git follows this file already".into());
        }
        let line = line(&row.path, what).ok_or(BAD_NAME)?;
        let file = Path::new(&at.root).join(".gitignore");
        let failed = |_| "Could not write .gitignore".to_owned();
        let old = match fs::symlink_metadata(&file) {
            // What a link leads to is not this repository's to change.
            Ok(meta) if !meta.is_file() || meta.len() > MAX => {
                return Err(".gitignore is no plain file".into());
            }
            Ok(_) => fs::read(&file).map_err(failed)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(failed(e)),
        };
        if let Some(new) = with_line(&old, &line) {
            write_atomic(&file, &new).map_err(failed)?;
        }
        let falls = |other: &&Entry| {
            let same = other.path == row.path;
            let kind = what == Ignore::Kind;
            other.is_uncommitted()
                && (same || kind && self::line(&other.path, what) == Some(line.clone()))
        };
        let staged: Vec<Entry> = rows.iter().filter(falls).cloned().collect();
        self.unstage(at, &staged, &Watch::default())?;
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_taken_as_it_is() {
        let one = |path: &str| line(path, Ignore::One);
        assert_eq!(one("notes.txt").as_deref(), Some("/notes.txt"));
        assert_eq!(one("out/").as_deref(), Some("/out/"));
        assert_eq!(one("a [1]*?.txt").as_deref(), Some("/a \\[1\\]\\*\\?.txt"));
        assert_eq!(one("#x \u{20}").as_deref(), Some("/#x\\ \\ "));
        assert_eq!(one("a\nb"), None);
        let kind = |path: &str| line(path, Ignore::Kind);
        assert_eq!(kind("logs/today.log").as_deref(), Some("*.log"));
        assert_eq!(kind("a.tar.gz").as_deref(), Some("*.gz"));
        for none in [".env", "Makefile", "x.", "out.d/"] {
            assert_eq!(kind(none), None, "{none}");
        }
    }

    #[test]
    fn the_file_keeps_what_it_says() {
        let text = |old: &str| {
            let new = with_line(old.as_bytes(), "*.log");
            new.map(|new| String::from_utf8(new).unwrap())
        };
        assert_eq!(text("").as_deref(), Some("*.log\n"));
        assert_eq!(text("target").as_deref(), Some("target\n*.log\n"));
        assert_eq!(text("target\r\nx\r\n").as_deref(), Some("target\r\nx\r\n*.log\r\n"));
        assert_eq!(text("*.log\r\nx"), None);
    }
}
