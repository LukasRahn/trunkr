//! What a new worktree of a project gets besides what git has: the files git ignores and the project
//! needs, copied from its main folder, and one command that runs once in it. The user picks both, on
//! this device. A config can be written by others, so a path is looked at once more each time it is
//! read, and the command runs only once it was agreed to
//! ([`confirmed_commands`](crate::confirmed_commands)).

use serde_json::{Map, Value, json};

use crate::shell::start_command_lines;

/// How many files one project can have, and how long the path of one is.
const MOST_FILES: usize = 200;
const LONGEST: usize = 400;

/// The setup of a project's new worktrees. An empty one says that the user wants none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    /// Paths in the repository, with `/`; a folder's ends in one.
    pub files: Vec<String>,
    /// One line, as it is typed into a terminal; empty: none.
    pub run: String,
}

/// `path` as a path within a repository, with `/`: `None` for one that leads out of it or into git's
/// own files, and for one that is no name on this disk.
pub fn inner_path(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    let is_part = |part: &str| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && !part.eq_ignore_ascii_case(".git")
            // Windows reads `.git ` and `.git.` as `.git`, and what is behind a `:` as a stream.
            && !part.ends_with(['.', ' '])
            && !part.contains(['\\', ':'])
            && !part.chars().any(char::is_control)
            // `GIT~1` is the short name of `.git`.
            && !part.to_ascii_lowercase().starts_with("git~")
    };
    (path.len() <= LONGEST && path.split('/').all(is_part)).then(|| path.to_owned())
}

impl Setup {
    pub fn new(files: impl IntoIterator<Item = String>, run: &str) -> Setup {
        let mut kept: Vec<String> = Vec::new();
        for file in files {
            let folder = if file.ends_with('/') { "/" } else { "" };
            let file = inner_path(&file).map(|path| path + folder);
            kept.extend(file.filter(|file| !kept.contains(file)));
        }
        kept.truncate(MOST_FILES);
        Setup { files: kept, run: one_line(run) }
    }

    pub fn from_json(v: &Value) -> Setup {
        let files = v.get("files").and_then(Value::as_array).into_iter().flatten();
        let files = files.filter_map(Value::as_str).map(str::to_owned);
        Setup::new(files, v.get("run").and_then(Value::as_str).unwrap_or_default())
    }

    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        if !self.files.is_empty() {
            json.insert("files".into(), json!(self.files));
        }
        if !self.run.is_empty() {
            json.insert("run".into(), self.run.as_str().into());
        }
        json.into()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.run.is_empty()
    }

    /// Both in a line: `.env, .env.local · npm ci`.
    pub fn line(&self) -> String {
        let run = Some(self.run.clone()).filter(|run| !run.is_empty());
        let files = Some(self.files.join(", ")).filter(|files| !files.is_empty());
        files.into_iter().chain(run).collect::<Vec<_>>().join(" \u{b7} ")
    }
}

/// `text` as the one line it is typed as.
fn one_line(text: &str) -> String {
    start_command_lines(Some(&text.replace('\r', "\n"))).join(" ")
}

/// What `command` is called where there is little room: `pnpm install` for
/// `pnpm install --frozen-lockfile && pnpm build`, `setup.sh` for `./scripts/setup.sh`.
pub fn short_name(command: &str) -> String {
    // PowerShell's `& "a program.exe"`.
    let command = command.trim_start_matches('&').trim_start();
    let quoted = command.chars().next().filter(|c| "\"'".contains(*c));
    let quoted = quoted.and_then(|quote| command[1..].split_once(quote));
    let (first, rest) = quoted.or_else(|| command.split_once(' ')).unwrap_or((command, ""));
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if name.is_empty() || name.ends_with(';') {
        return name.trim_end_matches(';').to_owned();
    }
    let is_word = |word: &&str| {
        !word.starts_with('-') && word.chars().all(|c| c.is_alphanumeric() || "-_:.".contains(c))
    };
    match rest.split_whitespace().next().filter(is_word) {
        Some(second) => format!("{name} {second}"),
        None => name.to_owned(),
    }
}

/// The files a package manager writes, and what it is told to make all of them there again.
const INSTALLS: [(&str, &str); 14] = [
    ("pnpm-lock.yaml", "pnpm install"),
    ("bun.lock", "bun install"),
    ("bun.lockb", "bun install"),
    ("yarn.lock", "yarn install"),
    ("package-lock.json", "npm ci"),
    ("npm-shrinkwrap.json", "npm ci"),
    ("uv.lock", "uv sync"),
    ("poetry.lock", "poetry install"),
    ("Pipfile.lock", "pipenv install"),
    ("Gemfile.lock", "bundle install"),
    ("composer.lock", "composer install"),
    ("mix.lock", "mix deps.get"),
    ("pubspec.lock", "dart pub get"),
    (".gitmodules", "git submodule update --init"),
];

/// A command that new worktrees of a project may need, by the files `is_there` finds in its folder.
/// Only ever proposed.
pub fn proposed_run(is_there: impl Fn(&str) -> bool) -> Option<&'static str> {
    INSTALLS.iter().find(|(file, _)| is_there(file)).map(|(_, run)| *run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_leads_nowhere_out_of_the_repository() {
        for fine in [".env", "apps/web/.env.local", "certs/", "a b/\u{fc}.key", "digit~1"] {
            assert_eq!(inner_path(fine).as_deref(), Some(fine.trim_end_matches('/')), "{fine}");
        }
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "../.env",
            "a/../../b",
            "a//b",
            "./.env",
            "C:/x",
            "C:\\x",
            "a\\b",
            ".git/config",
            "sub/.GIT/hooks",
            ".git./x",
            ".git /x",
            "GIT~1/config",
            "x:y",
            "a\nb",
        ] {
            assert_eq!(inner_path(bad), None, "{bad:?}");
        }
        assert_eq!(inner_path(&"a".repeat(401)), None);
    }

    #[test]
    fn a_setup_reads_back_and_says_itself_in_a_line() {
        let setup = Setup::new(
            [".env", "certs/", "../out", ".env"].map(String::from),
            " npm ci \r\n && npm run build\n",
        );
        assert_eq!(setup.files, [".env", "certs/"]);
        assert_eq!(setup.run, "npm ci && npm run build", "one line, however it was written");
        assert_eq!(Setup::from_json(&setup.to_json()), setup);
        assert_eq!(setup.line(), ".env, certs/ \u{b7} npm ci && npm run build");
        assert!(Setup::from_json(&json!({"files": "x", "run": 3})).is_empty());
        assert_eq!(Setup::default().to_json(), json!({}));
        assert_eq!(Setup::new([], "npm ci").line(), "npm ci");
    }

    #[test]
    fn a_command_goes_by_its_first_words() {
        for (command, name) in [
            ("npm ci", "npm ci"),
            ("pnpm install --frozen-lockfile && pnpm build", "pnpm install"),
            ("make", "make"),
            ("make -j8 deps", "make"),
            ("./scripts/setup.sh --all", "setup.sh"),
            (".\\scripts\\setup.ps1 -Quick", "setup.ps1"),
            ("cd app; npm ci", "cd"),
            ("npm run build:css", "npm run"),
            ("& \"C:/my tools/x.exe\" all", "x.exe all"),
            ("", ""),
        ] {
            assert_eq!(short_name(command), name, "{command}");
        }
    }

    #[test]
    fn the_package_managers_own_file_proposes_its_command() {
        let with = |files: &'static [&'static str]| proposed_run(move |file| files.contains(&file));
        assert_eq!(with(&["package-lock.json", "Cargo.lock"]), Some("npm ci"));
        assert_eq!(with(&["package-lock.json", "pnpm-lock.yaml"]), Some("pnpm install"));
        assert_eq!(with(&["Cargo.lock"]), None);
    }
}
