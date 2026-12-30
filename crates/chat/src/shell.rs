//! What a command an agent ran is, read off its line: a test, one that changes nothing a test could
//! speak of, or one nobody here knows. The last kind says so ([`What::Unknown`]) and is never taken
//! for a test. Nothing is run here, and a line that cannot be read to its end is unknown as well.

/// The most of a line that is read.
const MOST: usize = 32 * 1024;
/// Lines of an output that are looked at for a runner's last word.
const LAST: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Test,
    /// It looks, builds or keeps what is there, and changes no source.
    Quiet,
    Unknown,
}

/// A command line that holds a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Test {
    /// Its end is the end of the line: a line that went well says that the test did.
    pub decides: bool,
    /// Nothing else on the line can fail before it, so a line that failed says that the test did.
    pub alone: bool,
    /// Only the last lines of what it said are there, or all of them; not some picked ones.
    pub heard: bool,
    /// Something nobody knows ran after it on the same line.
    pub then_unknown: bool,
}

/// What follows a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    End,
    And,
    Or,
    Next,
    Pipe,
    /// It goes on beside what follows.
    Beside,
}

#[derive(Debug, Default)]
struct Piece {
    words: Vec<String>,
    /// It writes into a file by `>`.
    writes: bool,
    /// Commands that make words of it, `$(...)`.
    inner: Vec<(Piece, Then)>,
}

/// What `line` is, and how much a test in it says.
pub fn read(line: &str) -> (What, Option<Test>) {
    let Some(pieces) = pieces(line) else { return (What::Unknown, None) };
    let kinds: Vec<What> = pieces.iter().map(|(piece, _)| piece.what()).collect();
    let Some(last) = kinds.iter().rposition(|kind| *kind == What::Test) else {
        let unknown = kinds.contains(&What::Unknown);
        return (if unknown { What::Unknown } else { What::Quiet }, None);
    };
    let first = kinds.iter().position(|kind| *kind == What::Test).unwrap_or(last);
    let after = &pieces[first..];
    let ands = |(_, then): &(Piece, Then)| matches!(then, Then::And | Then::End);
    let steps = |(piece, _): &(Piece, Then)| piece.words.first().is_some_and(|w| w == "cd");
    let piped = pieces[last].1 == Then::Pipe;
    let filters = pieces[last..].iter().skip(1).take_while(|_| piped);
    let filters = filters.map(|(piece, then)| (piece.program(), *then));
    let mut heard = true;
    for (program, then) in filters {
        heard &= ["tail", "tee", "cat", "out-host", "out-string"].contains(&program.as_str());
        if then != Then::Pipe {
            break;
        }
    }
    let test = Test {
        decides: after.iter().all(ands),
        alone: pieces[..first].iter().all(steps) && after.len() == 1,
        heard: heard && !pieces[last].0.writes,
        then_unknown: kinds[last..].contains(&What::Unknown),
    };
    (What::Test, Some(test))
}

// ---- reading a line -----------------------------------------------------------------------------

struct Reader<'a> {
    rest: &'a str,
    /// Texts that begin with the next line, by the word they end with.
    texts: Vec<String>,
}

fn pieces(line: &str) -> Option<Vec<(Piece, Then)>> {
    if line.len() > MOST {
        return None;
    }
    let mut reader = Reader { rest: line, texts: Vec::new() };
    let all = reader.commands(false, 0)?;
    reader.rest.is_empty().then_some(all)
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn eat(&mut self, what: &str) -> bool {
        let rest = self.rest.strip_prefix(what);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    /// The commands up to the end, or to the `)` that closes them.
    fn commands(&mut self, inside: bool, deep: usize) -> Option<Vec<(Piece, Then)>> {
        if deep > 4 {
            return None;
        }
        let mut all = Vec::new();
        let mut piece = Piece::default();
        loop {
            while [" ", "\t", "\\\n", "\\\r\n"].iter().any(|blank| self.eat(blank)) {}
            let then = if self.rest.is_empty() {
                if inside {
                    return None;
                }
                Then::End
            } else if inside && self.eat(")") {
                piece.close(&mut all, Then::End)?;
                return Some(all);
            } else if self.eat("#") {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.next();
                }
                continue;
            } else if self.eat("&&") {
                Then::And
            } else if self.eat("||") {
                Then::Or
            } else if self.eat("|&") || self.eat("|") {
                Then::Pipe
            } else if self.eat(";") {
                Then::Next
            } else if self.eat("\r\n") || self.eat("\n") || self.eat("\r") {
                self.pass_texts()?;
                // After an operator the line goes on.
                if piece.is_empty() {
                    continue;
                }
                Then::Next
            } else if self.rest.starts_with("&>") {
                self.next();
                self.redirect(&mut piece, deep)?;
                continue;
            } else if self.eat("&") {
                // At the front it calls what follows, in PowerShell.
                if piece.is_empty() {
                    continue;
                }
                Then::Beside
            } else if self.rest.starts_with(['>', '<']) {
                self.redirect(&mut piece, deep)?;
                continue;
            } else if self.eat("{}") {
                piece.words.push("{}".into());
                continue;
            } else if self.rest.starts_with(['(', ')', '{', '}', '`']) {
                return None;
            } else {
                let (word, bare) = self.word(&mut piece, deep)?;
                // The number in front of `>` is no word of the command.
                if !(bare
                    && self.rest.starts_with(['>', '<'])
                    && (word == "*" || word.bytes().all(|b| b.is_ascii_digit())))
                {
                    piece.words.push(word);
                }
                continue;
            };
            if then == Then::End {
                piece.close(&mut all, then)?;
                return Some(all);
            }
            std::mem::take(&mut piece).close(&mut all, then)?;
        }
    }

    /// One word, and whether nothing in it was quoted.
    fn word(&mut self, piece: &mut Piece, deep: usize) -> Option<(String, bool)> {
        let (mut word, mut bare) = (String::new(), true);
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\n' | '\r' | ';' | '|' | '&' | '<' | '>' | ')' => break,
                '(' | '`' => return None,
                '\'' => {
                    self.next();
                    let (text, rest) = self.rest.split_once('\'')?;
                    word.push_str(text);
                    (self.rest, bare) = (rest, false);
                }
                '"' => {
                    self.next();
                    bare = false;
                    loop {
                        match self.next()? {
                            '"' => break,
                            '`' => return None,
                            '\\' if self.peek() == Some('"') => word.extend(self.next()),
                            '$' if self.eat("(") => {
                                piece.inner.extend(self.commands(true, deep + 1)?);
                            }
                            c => word.push(c),
                        }
                    }
                }
                '$' if self.eat("$(") => {
                    piece.inner.extend(self.commands(true, deep + 1)?);
                    word.push('$');
                }
                '\\' if self.rest.starts_with("\\\n") || self.rest.starts_with("\\\r\n") => break,
                c => {
                    self.next();
                    word.push(c);
                }
            }
        }
        Some((word, bare))
    }

    /// `>`, `>>`, `2>&1`, `<`, `<<END`: where it goes to.
    fn redirect(&mut self, piece: &mut Piece, deep: usize) -> Option<()> {
        if self.eat("<<<") || (!self.rest.starts_with("<<") && self.eat("<")) {
            self.space();
            self.word(piece, deep)?;
            return Some(());
        }
        if self.eat("<<") {
            self.eat("-");
            self.space();
            let (end, _) = self.word(piece, deep)?;
            self.texts.push(end);
            return (!self.texts.last()?.is_empty()).then_some(());
        }
        self.next();
        self.eat(">");
        self.eat("|");
        let another = self.eat("&");
        self.space();
        let (to, _) = self.word(piece, deep)?;
        let nowhere = ["/dev/null", "nul", "$null", "/dev/stdout", "/dev/stderr"];
        let same = another && to.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        piece.writes |= !same && !nowhere.contains(&to.to_ascii_lowercase().as_str());
        (!to.is_empty()).then_some(())
    }

    fn space(&mut self) {
        while self.eat(" ") {}
    }

    /// Passes the texts that `<<END` announced.
    fn pass_texts(&mut self) -> Option<()> {
        for end in std::mem::take(&mut self.texts) {
            loop {
                let (line, rest) = self.rest.split_once('\n').unwrap_or((self.rest, ""));
                // The end may close what the text is in, as in `$(cat <<END ...`.
                if line.trim() == end {
                    self.rest = rest;
                    break;
                }
                if rest.is_empty() {
                    return None;
                }
                self.rest = rest;
            }
        }
        Some(())
    }
}

/// Words that begin something with commands of its own in it.
const BLOCKS: [&str; 11] =
    ["for", "while", "until", "if", "case", "function", "foreach", "switch", "try", "do", "then"];

/// Programs that run another one, with how many words of their own come before it.
const WRAPS: [(&str, usize); 13] = [
    ("env", 0),
    ("time", 0),
    ("nice", 0),
    ("nohup", 0),
    ("command", 0),
    ("exec", 0),
    ("winpty", 0),
    ("call", 0),
    ("xvfb-run", 0),
    ("cross-env", 0),
    ("npx", 0),
    ("bunx", 0),
    ("timeout", 1),
];

/// Programs that only look, or only write what they build.
const QUIET: &[&str] = &[
    "[",
    "[[",
    "ack",
    "actionlint",
    "ag",
    "basename",
    "bat",
    "cat",
    "cd",
    "cksum",
    "cmp",
    "column",
    "comm",
    "cut",
    "date",
    "df",
    "diff",
    "dir",
    "dirname",
    "du",
    "echo",
    "egrep",
    "env",
    "exit",
    "export",
    "false",
    "fd",
    "fgrep",
    "file",
    "findstr",
    "flake8",
    "format-list",
    "format-table",
    "ft",
    "gc",
    "gci",
    "get-childitem",
    "get-command",
    "get-content",
    "get-date",
    "get-filehash",
    "get-item",
    "get-location",
    "get-process",
    "grep",
    "hadolint",
    "head",
    "hexdump",
    "history",
    "hostname",
    "id",
    "jq",
    "less",
    "ls",
    "lsof",
    "man",
    "md5sum",
    "measure-object",
    "more",
    "mypy",
    "netstat",
    "nl",
    "nproc",
    "od",
    "out-host",
    "out-null",
    "out-string",
    "pgrep",
    "popd",
    "printenv",
    "printf",
    "ps",
    "pushd",
    "pwd",
    "pylint",
    "pyright",
    "readlink",
    "realpath",
    "resolve-path",
    "rg",
    "select",
    "select-object",
    "select-string",
    "seq",
    "set",
    "set-location",
    "sha1sum",
    "sha256sum",
    "shellcheck",
    "sleep",
    "sls",
    "sort",
    "stat",
    "start-sleep",
    "strings",
    "tac",
    "tail",
    "tasklist",
    "test",
    "test-path",
    "top",
    "tr",
    "tree",
    "true",
    "tsc",
    "tty",
    "type",
    "uname",
    "uniq",
    "unset",
    "uptime",
    "wait",
    "wc",
    "where",
    "where-object",
    "whereis",
    "which",
    "whoami",
    "write-host",
    "write-output",
    "xxd",
];

/// Programs that are nothing but a test runner.
const RUNNERS: &[&str] = &[
    "ava",
    "bats",
    "busted",
    "ctest",
    "ginkgo",
    "gotestsum",
    "invoke-pester",
    "jasmine",
    "jest",
    "mocha",
    "nose2",
    "nosetests",
    "nox",
    "paratest",
    "pest",
    "phpunit",
    "prove",
    "py.test",
    "pytest",
    "rspec",
    "tap",
    "tox",
    "vitest",
    "vstest.console",
    "wtr",
    "web-test-runner",
];

/// Programs of one word and a `test` after it.
const WITH_TEST: &[&str] = &[
    "bazel",
    "buck",
    "buck2",
    "cabal",
    "cypress",
    "dart",
    "deno",
    "dotnet",
    "flutter",
    "lein",
    "meson",
    "mix",
    "ng",
    "nimble",
    "nx",
    "playwright",
    "rails",
    "rake",
    "sbt",
    "stack",
    "swift",
    "turbo",
    "xcodebuild",
    "zig",
];

/// Programs whose targets have the names the project gave them.
const MAKES: &[&str] =
    &["make", "gmake", "just", "task", "mage", "inv", "invoke", "ninja", "composer"];

impl Piece {
    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.inner.is_empty() && !self.writes
    }

    /// Adds it to `all`. `None`: an operator with nothing in front.
    fn close(self, all: &mut Vec<(Piece, Then)>, then: Then) -> Option<()> {
        if !self.is_empty() {
            all.push((self, then));
        } else if then != Then::End {
            // `;` after a line break, or a line that begins with an operator.
            return (then == Then::Next).then_some(());
        }
        Some(())
    }

    fn program(&self) -> String {
        self.words.first().map(|word| name_of(word)).unwrap_or_default()
    }

    fn what(&self) -> What {
        let words: Vec<&str> = self.words.iter().map(String::as_str).collect();
        let inner = self.inner.iter().map(|(piece, _)| piece.what());
        let known = inner.fold(true, |known, what| known && what == What::Quiet);
        match what(&words, 0) {
            What::Test => What::Test,
            What::Quiet if known && !self.writes => What::Quiet,
            _ => What::Unknown,
        }
    }
}

/// The program a word names: without its folder and its ending.
fn name_of(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    let end = [".exe", ".cmd", ".bat", ".ps1"].iter().find_map(|end| name.strip_suffix(end));
    end.map(str::to_owned).unwrap_or(name)
}

fn assigns(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// Whether the name of a script or a target is that of a test, as projects call them.
fn is_test_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mut parts = name.split([':', '-', '_', '.', '/']);
    let first = parts.next().unwrap_or_default();
    // They get a test ready, or only belong to one.
    const BESIDE: [&str; 16] = [
        "build",
        "clean",
        "compile",
        "coverage-report",
        "db",
        "deps",
        "down",
        "install",
        "lint",
        "prepare",
        "reset",
        "seed",
        "setup",
        "start",
        "update",
        "up",
    ];
    ["test", "tests", "vitest", "jest", "mocha", "pytest"].contains(&first)
        && !parts.any(|part| BESIDE.contains(&part))
}

/// What the command of these words is.
fn what(words: &[&str], deep: usize) -> What {
    let words = &words[words.iter().take_while(|word| assigns(word)).count()..];
    let Some((first, args)) = words.split_first() else { return What::Quiet };
    // `$env:CI='1'` alone.
    if first.starts_with("$env:") && first.contains('=') || assigns(first) {
        return What::Quiet;
    }
    let program = name_of(first);
    let program = program.as_str();
    if deep > 6 || BLOCKS.contains(&program) {
        return What::Unknown;
    }
    let has = |any: &[&str]| args.iter().any(|arg| any.contains(arg));
    // The words that are no options, each with where it stands.
    let plain = |from: usize| {
        args.iter()
            .enumerate()
            .skip(from)
            .find(|(_, a)| !a.starts_with('-'))
            .map(|(at, a)| (at, *a))
    };
    let sub = plain(0).map_or("", |(_, word)| word);
    let any = |name: &str| args.contains(&name);
    let quiet = |yes: bool| if yes { What::Quiet } else { What::Unknown };
    let tests = |yes: bool| if yes { What::Test } else { What::Unknown };
    if has(&["--help", "--version"]) || args == ["-h"] || args == ["-V"] || args == ["-v"] {
        return What::Quiet;
    }
    if let Some((_, own)) = WRAPS.iter().find(|(name, _)| *name == program) {
        let mut at = args.iter().take_while(|arg| arg.starts_with('-') || assigns(arg)).count();
        at += own;
        // `nice -n 5`, `timeout -k 5 60`.
        while args.get(at).is_some_and(|arg| arg.starts_with(|c: char| c.is_ascii_digit())) {
            at += 1;
        }
        return match args.get(at..).filter(|rest| !rest.is_empty()) {
            Some(rest) => what(rest, deep + 1),
            None => quiet(program == "env"),
        };
    }
    // `poetry run pytest`, `bundle exec rspec`.
    let runs = match program {
        "poetry" | "pipenv" | "uv" | "hatch" | "rye" | "pdm" | "pixi" => "run",
        "bundle" => "exec",
        _ => "",
    };
    if !runs.is_empty() {
        return match args.iter().position(|arg| *arg == runs) {
            Some(at) => {
                let rest = &args[at + 1..];
                let own = rest.iter().take_while(|arg| arg.starts_with('-')).count();
                what(&rest[own..], deep + 1)
            }
            None => What::Unknown,
        };
    }
    if RUNNERS.contains(&program) {
        // It lists them, or measures.
        let only =
            has(&["--collect-only", "--co", "--listTests", "--list-tests", "-N", "--fixtures"]);
        return if only { What::Quiet } else { tests(!["bench", "list", "init"].contains(&sub)) };
    }
    match program {
        "cargo" => cargo(args),
        "npm" | "pnpm" | "yarn" | "bun" => scripts(program, args, deep),
        "node" => tests(args.iter().any(|a| *a == "--test" || a.starts_with("--test="))),
        "python" | "python3" | "py" => match args.iter().position(|arg| *arg == "-m") {
            Some(at) => match args.get(at + 1) {
                Some(&"unittest" | &"doctest") => What::Test,
                Some(_) => what(&args[at + 1..], deep + 1),
                None => What::Unknown,
            },
            None => tests(sub.ends_with("manage.py") && any("test")),
        },
        "go" => match sub {
            "test" => tests(!has(&["-c", "-list", "-run=^$", "-run=NONE"])),
            _ => quiet(["build", "doc", "env", "list", "version", "vet"].contains(&sub)),
        },
        "gradle" | "gradlew" | "mvn" | "mvnw" => {
            let skips =
                args.iter().any(|a| a.starts_with("-DskipTests") || a.contains("test.skip"));
            let named = |arg: &&str| {
                let last = arg.rsplit(':').next().unwrap_or(arg);
                matches!(last, "test" | "check" | "verify" | "integration-test")
                    || last.ends_with("Test") && !last.starts_with("compile")
            };
            tests(!skips && args.iter().filter(|a| !a.starts_with('-')).any(named))
        }
        "php" => tests(sub.ends_with("artisan") && any("test")),
        "crystal" => tests(sub == "spec"),
        "dune" => tests(["test", "runtest"].contains(&sub)),
        "lerna" => tests(any("run") && args.iter().any(|a| is_test_name(a))),
        name if WITH_TEST.contains(&name) => {
            let named = |arg: &&str| {
                let word = arg.rsplit(':').next().unwrap_or(arg);
                word == "test" || word == "spec" && ["rails", "rake"].contains(&name)
            };
            // `nx run shop:test`, `turbo run test`, `nx affected -t test`.
            let far = ["nx", "turbo", "xcodebuild", "deno"].contains(&name);
            let at = args.iter().filter(|a| !a.starts_with('-'));
            let test = at.take(if far { 9 } else { 1 }).any(named);
            let test = test || name == "cypress" && sub == "run";
            if name == "dotnet" && !test {
                return quiet(["build", "list"].contains(&sub));
            }
            tests(test)
        }
        name if MAKES.contains(&name) => {
            let targets = args.iter().filter(|a| !a.starts_with('-') && !a.contains('='));
            let (mut test, mut other) = (false, false);
            targets.filter(|a| **a != "run").for_each(|a| {
                (test, other) = (test || is_test_name(a), other || !is_test_name(a));
            });
            tests(test && !other)
        }
        "git" => git(args),
        "gh" => quiet(!has(&["checkout", "co", "clone", "sync", "download"])),
        "docker" | "podman" => quiet(["images", "inspect", "logs", "ps"].contains(&sub)),
        "kubectl" => quiet(["describe", "get", "logs"].contains(&sub)),
        "curl" => {
            let short =
                |a: &&str| a.starts_with('-') && !a.starts_with("--") && a.contains(['o', 'O']);
            quiet(!has(&["--output", "--remote-name"]) && !args.iter().any(|a| short(&a)))
        }
        "find" => quiet(!has(&["-delete", "-exec", "-execdir", "-fprint", "-ok"])),
        "sed" | "awk" | "gawk" | "yq" | "perl" => {
            let edits = |a: &&str| a.starts_with("-i") || a.starts_with("--in-place");
            quiet(program != "perl" && !args.iter().any(|a| edits(&a)))
        }
        "xargs" => {
            let own = args.iter().take_while(|arg| arg.starts_with('-')).count();
            match args.get(own..).filter(|rest| !rest.is_empty()) {
                // What they are called with came through a pipe.
                Some(rest) => match what(rest, deep + 1) {
                    What::Quiet => What::Quiet,
                    _ => What::Unknown,
                },
                None => What::Quiet,
            }
        }
        "eslint" | "stylelint" | "golangci-lint" | "rubocop" | "biome" | "ruff" | "oxlint" => {
            let writes = ["--fix", "--write", "--apply", "-a", "-A", "--autocorrect", "--fix-only"];
            let formats = ["format", "fmt"].contains(&sub) && !has(&["--check", "--diff"]);
            quiet(!has(&writes) && !formats)
        }
        "prettier" | "black" | "isort" | "gofmt" | "rustfmt" | "dprint" => {
            let looks = ["--check", "-c", "-l", "--list-different", "-d", "--diff", "check"];
            quiet(has(&looks) && !has(&["-w", "--write"]))
        }
        "rustc" | "rustup" => quiet(["show", "which"].contains(&sub)),
        name => quiet(QUIET.contains(&name)),
    }
}

fn cargo(args: &[&str]) -> What {
    let mut words = args.iter().filter(|a| !a.starts_with(['-', '+']));
    let sub = words.next().copied().unwrap_or_default();
    let has = |any: &[&str]| args.iter().any(|arg| any.contains(arg));
    let builds = has(&["--no-run", "--list"]);
    let quiet = |yes: bool| if yes { What::Quiet } else { What::Unknown };
    match sub {
        "test" | "t" | "tarpaulin" => {
            if builds {
                What::Quiet
            } else {
                What::Test
            }
        }
        "nextest" | "insta" | "miri" | "llvm-cov" | "hack" => {
            match words.any(|w| ["run", "test", "nextest", "t", "r"].contains(w)) {
                _ if builds => What::Quiet,
                true => What::Test,
                false if sub == "llvm-cov" => What::Test,
                false => What::Unknown,
            }
        }
        "fmt" => quiet(has(&["--check"])),
        "clippy" => quiet(!has(&["--fix"])),
        "bench" => quiet(builds),
        _ => quiet(
            ["audit", "b", "build", "c", "check", "d", "deny", "doc", "metadata", "search", "tree"]
                .contains(&sub),
        ),
    }
}

/// A package manager: a script of the project, or a program of its packages.
fn scripts(program: &str, args: &[&str], deep: usize) -> What {
    let mut at = 0;
    while let Some(arg) = args.get(at).filter(|arg| arg.starts_with('-')) {
        let takes = ["--prefix", "-C", "--dir", "--cwd", "-w", "--workspace", "--filter", "-F"];
        // pnpm's `-w` is a switch.
        let takes = takes.contains(arg) && !(program == "pnpm" && *arg == "-w");
        at += 1 + usize::from(takes);
    }
    let Some((word, rest)) = args.get(at..).and_then(|args| args.split_first()) else {
        // `yarn` alone installs.
        return What::Unknown;
    };
    let quiet = |yes: bool| if yes { What::Quiet } else { What::Unknown };
    let script = |name: &str| match is_test_name(name) {
        true => What::Test,
        // They build or look, whatever a project does in them.
        false => quiet(["build", "typecheck", "type-check", "tsc"].contains(&name)),
    };
    let next = |args: &[&str]| {
        let own = args.iter().take_while(|a| a.starts_with('-')).count();
        args.get(own).copied().map(|name| (name.to_owned(), own))
    };
    match *word {
        "run" | "run-script" => next(rest).map_or(What::Quiet, |(name, _)| script(&name)),
        "exec" | "dlx" | "x" => match next(rest) {
            Some((_, own)) => what(&rest[own..], deep + 1),
            None => What::Unknown,
        },
        "t" | "tst" if program == "npm" => What::Test,
        "workspace" if program == "yarn" => scripts(program, rest.get(1..).unwrap_or(&[]), deep),
        "ls" | "list" | "view" | "why" | "outdated" | "root" | "bin" => What::Quiet,
        name if is_test_name(name) => What::Test,
        name if program != "npm" => match script(name) {
            // `yarn jest`: a program of one of the packages.
            What::Unknown if deep < 6 && !["npm", "pnpm", "yarn", "bun"].contains(&name) => {
                what(&args[at..], deep + 1)
            }
            what => what,
        },
        _ => What::Unknown,
    }
}

fn git(args: &[&str]) -> What {
    let mut at = 0;
    while let Some(arg) = args.get(at).filter(|arg| arg.starts_with('-')) {
        at += 1 + usize::from(["-C", "-c"].contains(arg));
    }
    let sub = args.get(at).copied().unwrap_or_default();
    let looks = [
        "add",
        "blame",
        "branch",
        "cat-file",
        "check-ignore",
        "commit",
        "config",
        "describe",
        "diff",
        "fetch",
        "grep",
        "log",
        "ls-files",
        "ls-remote",
        "ls-tree",
        "merge-base",
        "name-rev",
        "push",
        "reflog",
        "remote",
        "rev-list",
        "rev-parse",
        "shortlog",
        "show",
        "show-ref",
        "status",
        "tag",
    ];
    if looks.contains(&sub) { What::Quiet } else { What::Unknown }
}

// ---- what a runner says --------------------------------------------------------------------------

/// What the runner itself said at its end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub passed: u64,
    pub failed: u64,
    /// It said so by numbers, or in a word of its own.
    pub spoke: bool,
    /// Something in it says that it did not go well.
    pub trouble: bool,
}

impl Said {
    /// `14 passed`, `1 failed, 13 passed`.
    pub fn words(&self) -> Option<String> {
        match (self.failed, self.passed) {
            (0, 0) => None,
            (0, passed) => Some(format!("{passed} passed")),
            (failed, 0) => Some(format!("{failed} failed")),
            (failed, passed) => Some(format!("{failed} failed, {passed} passed")),
        }
    }
}

/// Reads the last lines of a test's output. Only what a runner writes as its sum counts; the words
/// of a test about something that failed do not.
pub fn said(output: &str) -> Said {
    let mut said = Said::default();
    let lines: Vec<&str> = output.lines().rev().take(LAST).collect();
    for line in lines.into_iter().rev() {
        let line = plain(line);
        let line = line.trim().trim_matches(['=', '-', ' ']);
        let low = line.to_ascii_lowercase();
        let begins = |any: &[&str]| any.iter().any(|with| low.starts_with(with));
        if begins(&["error:", "npm err", "npm error", "fatal:", "panicked"])
            || low == "fail"
            || low.starts_with("fail\t")
            || low.contains("elifecycle")
            || low.contains("build failed")
        {
            said.trouble = true;
        }
        // Go names each package.
        if low.starts_with("ok  ") || low.starts_with("ok\t") {
            said.spoke |= !low.contains("no tests to run");
            continue;
        }
        // Files, not tests, and what a runner says of its own time.
        if begins(&["test files", "test suites", "suites", "snapshots", "# suites"]) {
            continue;
        }
        let Some((passed, failed)) = sum(&low) else { continue };
        said.spoke = true;
        said.passed += passed;
        said.failed += failed;
    }
    said
}

/// `line` without the colours a terminal is told.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Up to the letter that ends it.
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

/// The words of a runner's sum, each with whether something ends it: `passed: 14,` has the number
/// after its word, `14 passed,` before it.
fn words_of(line: &str) -> Vec<(&str, bool)> {
    let splits = |c: char| c.is_whitespace() || ",;:|()[]!.=".contains(c);
    let mut words = Vec::new();
    let mut rest = line;
    while let Some(from) = rest.find(|c| !splits(c)) {
        rest = &rest[from..];
        let to = rest.find(splits).unwrap_or(rest.len());
        let (word, after) = rest.split_at(to);
        if word.contains(|c: char| c.is_alphanumeric()) {
            words.push((
                word,
                after.trim_start().starts_with([',', ';', ')', '|']) || after.trim().is_empty(),
            ));
        }
        rest = after;
    }
    words
}

/// What may stand in a sum beside its numbers.
const BESIDE: &[&str] = &[
    "across",
    "and",
    "assertions",
    "binaries",
    "calls",
    "cancelled",
    "completed",
    "deselected",
    "did",
    "duration",
    "elapsed",
    "example",
    "examples",
    "executed",
    "expect",
    "file",
    "files",
    "filtered",
    "finished",
    "flaky",
    "ignored",
    "in",
    "leaky",
    "measured",
    "ms",
    "no",
    "ok",
    "omissions",
    "out",
    "pending",
    "rerun",
    "result",
    "run",
    "runs",
    "s",
    "seconds",
    "skipped",
    "slow",
    "step",
    "steps",
    "summary",
    "test",
    "tests",
    "time",
    "todo",
    "total",
    "unexpected",
    "warning",
    "warnings",
    "with",
    "xfailed",
    "xpassed",
];

/// Passed and failed of a line that is a runner's sum, in lower case. `None`: it is none.
fn sum(line: &str) -> Option<(u64, u64)> {
    let words = words_of(line);
    if words.len() > 40 {
        return None;
    }
    let good = |word: &str| ["pass", "passed", "passing", "passes"].contains(&word);
    let bad = |word: &str| {
        ["fail", "failed", "failing", "failure", "failures", "error", "errors"].contains(&word)
    };
    let all = |word: &str| ["example", "examples", "run", "runs", "test", "tests"].contains(&word);
    let number = |word: &str| word.parse::<u64>().ok();
    let (mut passed, mut failed, mut ran) = (None, None, None);
    let (mut at, mut strange) = (0, 0);
    while at < words.len() {
        let (word, _) = words[at];
        let (next, ends) = words.get(at + 1).copied().unwrap_or_default();
        let counts = |word: &str| good(word) || bad(word) || all(word);
        let pair = match (number(word), number(next)) {
            (Some(n), None) if !words[at].1 && counts(next) => Some((n, next)),
            (None, Some(n)) if ends && counts(word) => Some((n, word)),
            _ => None,
        };
        if let Some((n, what)) = pair {
            let slot = match what {
                what if good(what) => &mut passed,
                what if bad(what) => &mut failed,
                _ => &mut ran,
            };
            *slot = Some(slot.unwrap_or(0) + n);
            at += 2;
            continue;
        }
        // `1.2s`, `100%`.
        let figure = word.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
        let figure = !figure.is_empty() && figure.bytes().all(|b| b.is_ascii_digit());
        strange += usize::from(!figure && !counts(word) && !BESIDE.contains(&word));
        at += 1;
    }
    if strange > 0 || passed.or(failed).is_none() {
        return None;
    }
    let bad = failed.unwrap_or(0);
    Some((passed.unwrap_or_else(|| ran.unwrap_or(0).saturating_sub(bad)), bad))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(line: &str) -> What {
        read(line).0
    }

    /// WHEN a command is one of the tests people run THEN it is one, however it is dressed.
    #[test]
    fn tests_are_known_by_their_runner() {
        for line in [
            "cargo test",
            "cargo +nightly test --workspace -- --nocapture",
            "cd /e/shop && RUST_BACKTRACE=1 cargo nextest run --profile ci 2>&1",
            "npm test -- cart",
            "npm run test:unit",
            "npm --prefix web test",
            "yarn jest src/cart.test.ts",
            "pnpm --filter shop test",
            "pnpm exec vitest run",
            "npx --yes vitest run cart",
            "bun test",
            "node --test ci/",
            "python -m pytest -q tests/test_cart.py",
            ".venv/Scripts/python.exe -m unittest",
            "uv run pytest",
            "poetry run python -m pytest",
            "timeout 60 go test ./...",
            "./gradlew :shop:test",
            "mvn -q verify",
            "dotnet test Shop.sln",
            "bundle exec rspec",
            "vendor/bin/phpunit --filter Cart",
            "make test",
            "$env:CI='1'; npm test",
            "& \"C:/Program Files/nodejs/npm.cmd\" test",
            "npx playwright test",
            "npx nx run shop:test",
        ] {
            assert_eq!(kind(line), What::Test, "{line}");
        }
    }

    /// WHEN a command is not known to be a test THEN it is not called one; builds, lints and what
    /// only gets a test ready are none.
    #[test]
    fn an_unknown_command_is_unknown() {
        for line in [
            "./check.sh",
            "npm run lint",
            "npm install",
            "npm run test:setup",
            "node scripts/test.js",
            "python tests/run.py",
            "sed -i s/a/b/ src/cart.rs",
            "cargo fmt",
            "echo x > src/cart.rs",
            "cat > src/cart.rs <<'EOF'\ncargo test\nEOF",
            "git checkout -- .",
            "for f in *; do cargo test; done",
            "(cargo test)",
            "make",
            "make build test",
            "rm -rf target",
            "echo `date`",
            "cargo run -- test",
            "eval \"cargo test\"",
            "echo 'open",
        ] {
            assert_eq!(kind(line), What::Unknown, "{line}");
        }
        for line in [
            "",
            "ls -la && git status",
            "cat src/cart.rs | grep -n total | head -5",
            "cargo test --no-run",
            "cargo clippy --workspace --all-targets -- -D warnings",
            "cargo fmt --check",
            "echo \"cargo test\"",
            "git commit -m \"$(cat <<'EOF'\nThe cart's total (it's less)\n\ncargo test\nEOF\n)\"",
            "git -C ../shop log --oneline",
            "sed -n 1,20p src/cart.rs",
            "npx tsc --noEmit",
            "find . -name '*.rs' | xargs wc -l",
            "cd /e/shop # cargo test",
        ] {
            assert_eq!(kind(line), What::Quiet, "{line}");
        }
    }

    /// WHEN another command stands between a test and the end of the line THEN how the line ended
    /// says nothing of the test.
    #[test]
    fn a_pipe_hides_how_a_test_ended() {
        let test = |line: &str| read(line).1.expect(line);
        let plain = test("cargo test");
        assert!(plain.decides && plain.alone && plain.heard && !plain.then_unknown);
        let built = test("npm run build && npm test");
        assert!(built.decides && !built.alone);
        assert!(test("cd web && npm test").alone);
        let cut = test("cargo test 2>&1 | tail -20");
        assert!(!cut.decides && cut.heard);
        assert!(!test("cargo test | grep ok").heard);
        assert!(!test("cargo test || true").decides);
        assert!(!test("cargo test; echo done").decides);
        assert!(!test("cargo test &").decides);
        assert!(test("cargo test && git commit -m x").decides);
        assert!(test("cargo test && ./publish.sh").then_unknown);
        assert!(!test("./prepare.sh && cargo test").then_unknown);
        assert!(!test("cargo test > out.txt").heard);
    }

    /// WHEN a runner says how many passed THEN those are the numbers, and words about a failure in a
    /// test's own output are none.
    #[test]
    fn a_runners_sum_is_read() {
        let of = |text: &str| {
            let said = said(text);
            (said.passed, said.failed, said.spoke, said.trouble)
        };
        let cargo = "running 3 tests\ntest a ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored; \
                     0 measured; 2 filtered out; finished in 0.01s\n";
        assert_eq!(of(cargo), (3, 0, true, false));
        assert_eq!(
            of(
                "test result: FAILED. 13 passed; 1 failed; 0 ignored\n\nerror: test failed, to rerun \
                pass `--lib`"
            ),
            (13, 1, true, true)
        );
        assert_eq!(of("running 0 tests\ntest result: ok. 0 passed; 0 failed"), (0, 0, true, false));
        assert_eq!(of("14 passed, 0 failed\nTime 1.2 s"), (14, 0, true, false));
        assert_eq!(
            of("     Summary [   1.2s] 20 tests run: 19 passed, 1 failed"),
            (19, 1, true, false)
        );
        assert_eq!(
            of(
                "Test Suites: 1 failed, 2 passed, 3 total\nTests:       1 failed, 13 passed, 14 total"
            ),
            (13, 1, true, false)
        );
        assert_eq!(
            of(" Test Files  2 passed (2)\n      Tests  14 passed (14)"),
            (14, 0, true, false)
        );
        assert_eq!(of("  14 passing (22ms)\n  2 failing"), (14, 2, true, false));
        assert_eq!(of("===== 3 failed, 10 passed in 0.12s ====="), (10, 3, true, false));
        assert_eq!(
            of("\u{1b}[32m===== \u{1b}[1m10 passed\u{1b}[0m in 0.12s ====="),
            (10, 0, true, false)
        );
        assert_eq!(of("# tests 14\n# pass 13\n# fail 1"), (13, 1, true, false));
        assert_eq!(of("14 examples, 2 failures"), (12, 2, true, false));
        assert_eq!(of("Tests run: 14, Failures: 1, Errors: 0, Skipped: 0"), (13, 1, true, false));
        assert_eq!(
            of("Passed!  - Failed:     0, Passed:    14, Skipped:     0, Total:    14"),
            (14, 0, true, false)
        );
        assert_eq!(of("ok  \tshop/cart\t0.01s\nFAIL\tshop/mail\t0.02s\nFAIL"), (0, 0, true, true));
        assert_eq!(
            of("the login failed 3 times\nretry: 2 errors were handled"),
            (0, 0, false, false)
        );
        assert_eq!(said("14 passed, 0 failed").words().as_deref(), Some("14 passed"));
    }
}
