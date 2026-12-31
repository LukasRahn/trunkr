//! What somebody who is to write a pull request has to know: the messages of its commits, all that they
//! change together, and the text the repository wants one to begin with.

use std::path::Path;

use trunkr_core::sftp::visible_name;

use crate::brief::{Brief, NAMED, NAMES, SHOWN, Writes, add, by_file, cut, is_secret};
use crate::diff::DIFF_ARGS;
use crate::github::template;
use crate::run::{Call, SCAN, Watch};
use crate::service::{Disk, Git, RepoAt, failure, not_run};
use crate::whole::WholeFile;

/// So many commits are told, and so much of one message and of all together, in bytes.
const COMMITS: &str = "--max-count=60";
const MESSAGE: usize = 1024;
const MESSAGES: usize = 12 * 1024;
/// The longest template that is told.
const TEMPLATE: usize = 8 * 1024;

fn word(letter: char) -> &'static str {
    match letter {
        'A' | 'C' => "new",
        'D' => "deleted",
        'R' => "renamed",
        _ => "changed",
    }
}

impl Git {
    /// What a pull request of `branch`, the one checked out, into `base` of `remote` would bring.
    pub fn pull_brief(
        &self,
        at: &RepoAt,
        remote: &str,
        base: &str,
        branch: &str,
        watch: &Watch,
    ) -> Result<Brief, String> {
        self.gate(&at.root)?;
        let ask = |args: &[&str]| {
            let call = Call { watch: Some(watch), ..Call::new(args, &at.root, &SCAN) };
            let out = self.run(&call).map_err(not_run)?;
            match out.code {
                0 => Ok(out.stdout),
                _ => Err(failure(&out.stderr, &format!("git {} failed", args[0]))),
            }
        };
        // An agent may commit meanwhile: all of it is about the branch as it is now.
        let tip = format!("refs/heads/{branch}^{{commit}}");
        let here = ask(&["rev-parse", "--verify", "--end-of-options", &tip])?.trim().to_owned();
        let from = ask(&["merge-base", &format!("refs/remotes/{remote}/{base}"), &here])?;
        let from = from.trim();
        let files = self.files_in(at, &here, Some(from), watch)?.files;
        if files.is_empty() {
            return Err("There is nothing to write about".into());
        }

        let mut changes = String::new();
        let secret = |file: &WholeFile| {
            let entry = &file.entry;
            std::iter::once(&entry.path).chain(&entry.from).any(|path| is_secret(path))
        };
        for file in files.iter().take(NAMED) {
            let from = file.from().map(|from| format!(" from {}", visible_name(from)));
            let hidden = if secret(file) { " (not shown)" } else { "" };
            changes.push_str(&format!(
                "{} {}{}{hidden}\n",
                word(file.entry.index),
                visible_name(&file.entry.path),
                from.unwrap_or_default(),
            ));
        }
        if files.len() > NAMED {
            changes.push_str(&format!("and {} more files\n", files.len() - NAMED));
        }
        changes.push('\n');

        let mut names = 0;
        let open = files.iter().filter(|file| !secret(file)).take(SHOWN).take_while(|file| {
            names += file.entry.path.len() + file.from().map_or(0, str::len) + 6;
            names < NAMES
        });
        let paths: Vec<&str> =
            open.flat_map(|file| [Some(file.entry.path.as_str()), file.from()]).flatten().collect();
        if !paths.is_empty() {
            let args =
                [&["--literal-pathspecs"], &DIFF_ARGS[..], &["-M", from, &here, "--"], &paths]
                    .concat();
            let diffs = ask(&args)?;
            for file in by_file(&diffs) {
                if !add(&mut changes, file) {
                    break;
                }
            }
        }

        let range = format!("{from}..{here}");
        let args = [
            "log",
            "--no-show-signature",
            "--no-merges",
            "--encoding=UTF-8",
            "-z",
            "--format=%B",
            COMMITS,
            &range,
            "--",
        ];
        let said = ask(&args)?;
        let mut room = MESSAGES;
        let messages =
            said.split('\0').map(|it| cut(it.trim(), MESSAGE)).filter(|it| !it.is_empty());
        let mut commits: Vec<String> = messages
            .take_while(|message| {
                room = room.saturating_sub(message.len());
                room > 0
            })
            .map(str::to_owned)
            .collect();
        commits.reverse();
        let template = match at.disk {
            Disk::Here => template(Path::new(&at.root)).filter(|text| !text.trim().is_empty()),
            Disk::Server(_) => None,
        };
        let template = template.map(|text| cut(&text, TEMPLATE).to_owned());
        let subjects = self.last_subjects(at)?;
        Ok(Brief { writes: Writes::Pull { commits, template }, changes, subjects })
    }
}
