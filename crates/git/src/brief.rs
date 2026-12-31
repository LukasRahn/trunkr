//! What somebody who is to write a commit's message, or a pull request's title and text, has to know:
//! the changes as text, cut at a sensible size, and the subjects of the last commits, for their
//! language and style.
//!
//! A file whose name says that it holds a secret is named and not shown.

use std::fs;
use std::path::Path;

use trunkr_core::sftp::visible_name;

use crate::changes::{Entry, EntryKind};
use crate::diff::{DIFF_ARGS, empty_tree, new_file};
use crate::run::{Call, SCAN, Watch, one_line};
use crate::service::{Disk, Git, RepoAt, failure, not_run};
use crate::ticks::{Tick, Ticked};

/// How much of one file is told, and of all together, in bytes.
pub(crate) const ONE: usize = 8 * 1024;
const ALL: usize = 60 * 1024;
/// How many files are shown, and how many named.
pub(crate) const SHOWN: usize = 120;
pub(crate) const NAMED: usize = 400;
/// The names in one call, in bytes: Windows takes a line of 32 KB at most.
pub(crate) const NAMES: usize = 16 * 1024;
/// How many of the last commits show the style.
const SUBJECTS: &str = "--max-count=10";

/// What is to be written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Writes {
    #[default]
    Commit,
    /// The title and the text of a pull request.
    Pull {
        /// The messages of its commits, the oldest first.
        commits: Vec<String>,
        /// The text the repository wants one to begin with.
        template: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Brief {
    pub writes: Writes,
    /// Each file with what happens to it, then the diffs.
    pub changes: String,
    /// Of the last commits, the newest first.
    pub subjects: Vec<String>,
}

/// Whether a file of this name is likely to hold a password, a key or a token.
pub fn is_secret(path: &str) -> bool {
    let path = path.to_lowercase();
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let private =
        ["secret", "secrets", "credentials", ".ssh", ".aws", ".gnupg", ".kube", ".docker"];
    if folders.split('/').any(|folder| private.contains(&folder)) {
        return true;
    }
    // Only an example of one, to be read by everybody.
    let sample =
        [".example", ".sample", ".template", ".dist"].iter().any(|end| name.ends_with(end));
    let starts = [".env", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "credential", "secret"];
    let ends = [
        ".env",
        ".pem",
        ".key",
        ".pfx",
        ".p12",
        ".jks",
        ".keystore",
        ".kdbx",
        ".ppk",
        ".ovpn",
        ".tfvars",
        ".tfstate",
    ];
    let whole = [
        ".npmrc",
        ".netrc",
        "_netrc",
        ".pypirc",
        ".git-credentials",
        ".htpasswd",
        ".pgpass",
        ".dockercfg",
        "wp-config.php",
    ];
    // However its words are joined: `api_key`, `apiKey`, `api-key`.
    let within = ["password", "passwd", "privatekey", "serviceaccount", "apikey"];
    let joined: String = name.chars().filter(|c| !matches!(c, '-' | '_' | '.')).collect();
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    // Not the tokens of a design or a language, which are code.
    let holds_text = ["", "txt", "json", "yaml", "yml", "toml", "ini", "cfg", "conf"];
    let token = holds_text.contains(&end) && (stem.ends_with("token") || stem.ends_with("tokens"));
    !sample
        && (token
            || starts.iter().any(|start| name.starts_with(start))
            || ends.iter().any(|end| name.ends_with(end))
            || whole.contains(&name)
            || within.iter().any(|part| joined.contains(part)))
}

/// What happens to the file, in a word.
fn word(entry: &Entry, tick: Tick) -> &'static str {
    let letter = match tick {
        Tick::Half => entry.index,
        _ if entry.is_new() || !entry.is_staged() => entry.tree,
        _ => entry.index,
    };
    match letter {
        '?' | 'A' | 'C' => "new",
        'D' => "deleted",
        'R' => "renamed",
        _ => "changed",
    }
}

/// The start of `text`, `max` bytes at most, up to the end of a line.
pub(crate) fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let end = text.floor_char_boundary(max);
    &text[..text[..end].rfind('\n').map_or(end, |at| at + 1)]
}

/// Adds a file's text to `out`, cut at its share and at what is left of all.
pub(crate) fn add(out: &mut String, text: &str) -> bool {
    let room = ALL.saturating_sub(out.len());
    let part = cut(text, ONE.min(room));
    out.push_str(part);
    if part.len() < text.len() {
        out.push_str("[the rest is left out]\n");
    }
    out.len() < ALL
}

/// `git diff` of several files as one text each. A line of a file always has a mark in front.
pub(crate) fn by_file(diff: &str) -> Vec<&str> {
    let mut starts: Vec<usize> =
        diff.match_indices("\ndiff --git ").map(|(at, _)| at + 1).collect();
    if diff.starts_with("diff --git ") {
        starts.insert(0, 0);
    }
    let ends = starts.iter().skip(1).copied().chain([diff.len()]);
    starts.iter().zip(ends).map(|(start, end)| &diff[*start..end]).collect()
}

impl Git {
    /// What the ticked files of `shown` bring.
    pub fn brief(&self, at: &RepoAt, shown: &Ticked, watch: &Watch) -> Result<Brief, String> {
        self.gate(&at.root)?;
        let rows: Vec<(&Entry, Tick)> =
            shown.rows().filter(|(_, tick)| *tick != Tick::Off).collect();
        let mut changes = String::new();
        for (entry, tick) in rows.iter().take(NAMED) {
            let from = entry.from.as_ref().map(|from| format!(" from {}", visible_name(from)));
            let hidden = if is_secret(&entry.path) { " (not shown)" } else { "" };
            let line = [
                word(entry, *tick),
                " ",
                &visible_name(&entry.path),
                &from.unwrap_or_default(),
                hidden,
                "\n",
            ];
            changes.extend(line);
        }
        if rows.len() > NAMED {
            changes.push_str(&format!("and {} more files\n", rows.len() - NAMED));
        }
        changes.push('\n');

        let mut names = 0;
        let open: Vec<(&Entry, Tick)> = rows
            .into_iter()
            .filter(|(entry, _)| {
                let secret = |path: &String| is_secret(path);
                entry.kind == EntryKind::File
                    && !std::iter::once(&entry.path).chain(&entry.from).any(secret)
            })
            .take(SHOWN)
            .take_while(|(entry, _)| {
                names += entry.path.len() + entry.from.as_ref().map_or(0, String::len) + 6;
                names < NAMES
            })
            .collect();
        let is = |(entry, tick): &&(&Entry, Tick), half: bool| {
            (*tick == Tick::Half) == half && (half || !entry.is_new())
        };
        // With the last commit, or with nothing before the first.
        let oid = &shown.changes.status.oid;
        let base = if oid.is_empty() { empty_tree(oid) } else { "HEAD" };
        for half in [false, true] {
            let paths: Vec<&str> = open
                .iter()
                .filter(|row| is(row, half))
                .flat_map(|(entry, _)| [Some(entry.path.as_str()), entry.from.as_deref()])
                .flatten()
                .collect();
            if paths.is_empty() {
                continue;
            }
            let side: &[&str] = if half { &["--cached"] } else { &[] };
            let args =
                [&["--literal-pathspecs"], &DIFF_ARGS[..], &["-M"], side, &[base, "--"], &paths]
                    .concat();
            let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) };
            let out = self.run(&call).map_err(not_run)?;
            if out.code != 0 {
                return Err(failure(&out.stderr, "git diff failed"));
            }
            for file in by_file(&out.stdout) {
                if !add(&mut changes, file) {
                    break;
                }
            }
        }
        if at.disk == Disk::Here
            && let Ok(real_root) = fs::canonicalize(&at.root)
        {
            let new = open.iter().filter(|(entry, tick)| entry.is_new() && *tick == Tick::On);
            for (entry, _) in new {
                let Ok(text) = new_file(&real_root, Path::new(&at.root), &entry.path) else {
                    continue;
                };
                let lines: String =
                    cut(&text, ONE).lines().map(|line| format!("+{line}\n")).collect();
                let more = if text.len() > ONE { "[the rest is left out]\n" } else { "" };
                let head = format!("new file {}\n", visible_name(&entry.path));
                if !add(&mut changes, &format!("{head}{lines}{more}")) {
                    break;
                }
            }
        }
        let subjects = if oid.is_empty() { Vec::new() } else { self.last_subjects(at)? };
        Ok(Brief { writes: Writes::Commit, changes, subjects })
    }

    pub(crate) fn last_subjects(&self, at: &RepoAt) -> Result<Vec<String>, String> {
        let args = [
            "log",
            "--no-show-signature",
            "--no-merges",
            "--encoding=UTF-8",
            "--format=%s",
            SUBJECTS,
            "HEAD",
            "--",
        ];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git log failed"));
        }
        Ok(out.stdout.lines().filter(|line| !line.trim().is_empty()).map(one_line).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_looks_like_a_secret_is_known_by_its_name() {
        for name in [
            ".env",
            "web/.env.production",
            "prod.env",
            "deploy/server.PEM",
            "id_ed25519",
            "config/credentials.json",
            "secrets.yaml",
            ".npmrc",
            "my-passwords.txt",
            "deploy/secrets/a.txt",
            "service_account.json",
            "serviceAccountKey.json",
            "apikey.txt",
            "token.txt",
            "github-tokens.json",
            ".kube/config",
            "home/.docker/config.json",
        ] {
            assert!(is_secret(name), "{name}");
        }
        for name in [
            ".env.example",
            "src/environment.rs",
            "keyboard.rs",
            "src/sign_in.rs",
            "src/tokens.rs",
            "tokenizer.json",
        ] {
            assert!(!is_secret(name), "{name}");
        }
    }

    #[test]
    fn a_text_is_cut_at_the_end_of_a_line() {
        assert_eq!(cut("one\ntwo\n", 20), "one\ntwo\n");
        assert_eq!(cut("one\ntwo\n", 6), "one\n");
        assert_eq!(cut("\u{fc}\u{fc}\u{fc}", 3), "\u{fc}");
        let two = "diff --git a/x b/x\n@@\n+diff --git\ndiff --git a/y b/y\n-1\n";
        let files = by_file(two);
        assert_eq!(files.len(), 2);
        assert!(files[0].ends_with("+diff --git\n") && files[1].starts_with("diff --git a/y"));
        assert!(by_file("").is_empty());
    }
}
