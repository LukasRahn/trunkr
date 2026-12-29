//! What a pane is called by the program that runs in its shell: "npm run dev". It goes into the
//! window, into messages and to other panes' agents, so of what was typed only the program and its
//! first plain words are taken: the first option ends it, and so does anything that could be a key,
//! a password or an address with one.

use crate::pane_names::AGENT_PANE_NAME_LEN;

/// How many words of a command follow its program.
const WORDS: usize = 2;
/// A longer word is no plain one.
const WORD_LEN: usize = 24;
/// What runs a script: `node …/npm-cli.js run dev` is npm.
const RUNNERS: [&str; 3] = ["node", "nodejs", "bun"];
/// Files a package starts by, whatever it is.
const ENTRIES: [&str; 6] = ["cli", "index", "main", "bin", "start", "run"];
/// Programs a shell starts without the user: a console's own host.
const HOSTS: [&str; 3] = ["conhost", "openconsole", "wslhost"];

/// Shells that take the command to run as one argument after `-c`.
const SHELLS: [&str; 6] = ["bash", "sh", "zsh", "dash", "ksh", "fish"];
/// What stands before the command a shell was given, and is not it: where it runs, and with what.
const BEFORE: [&str; 11] =
    ["cd", "chdir", "pushd", "set-location", "sl", "set", "export", "source", ".", "chcp", "title"];
/// Words that only start the command behind them.
const STARTS: [&str; 3] = ["call", "exec", "command"];
/// PowerShell's options that take no value.
const BARE: [&str; 7] = ["nologo", "noexit", "noprofile", "noninteractive", "sta", "mta", "login"];
/// How many shells deep a command is looked for.
const DEPTH: u8 = 3;

/// The name of the program with these arguments, its own path or name the first. `None` for one that
/// has none to show. A shell that was started for one command is that command.
pub fn command_name(args: &[String]) -> Option<String> {
    name_within(args, DEPTH)
}

fn name_within(args: &[String], depth: u8) -> Option<String> {
    let (first, rest) = args.split_first()?;
    let program = program_name(first)?;
    let lower = program.to_lowercase();
    if HOSTS.contains(&lower.as_str()) {
        return None;
    }
    if let Some(line) = given_command(&lower, rest) {
        // A program by its path, a batch file mostly, which the console's own interpreter runs: that
        // may hold blanks, which nothing quotes any more.
        if !SHELLS.contains(&lower.as_str())
            && let Some((file, rest)) = file_at(&line)
        {
            return named(&file, rest.split_whitespace());
        }
        let inner = depth.checked_sub(1).and_then(|depth| {
            commands_in(&line).iter().find_map(|command| name_within(command, depth))
        });
        return inner.or(Some(program));
    }
    if RUNNERS.contains(&lower.as_str())
        && let Some((script, rest)) = rest.split_first()
        && let Some(script) = installed(script)
    {
        return named(&script, rest.iter().map(String::as_str));
    }
    named(&program, rest.iter().map(String::as_str))
}

/// The command that shell `shell` was started for with these arguments. Only among its own options: what
/// follows a script is that one's, and may be anything (`-c hunter2`).
fn given_command(shell: &str, args: &[String]) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let option = arg.to_ascii_lowercase();
        let line = |rest: std::slice::Iter<String>| rest.as_slice().join(" ");
        match shell {
            "cmd" if option == "/c" => return Some(line(args)),
            // One that stays open (`/k`) is a shell all the same.
            "cmd" if option.starts_with('/') && option != "/k" => {}
            // It takes any beginning of an option's name.
            "powershell" | "pwsh" => {
                let name = option.strip_prefix('-').filter(|name| !name.is_empty())?;
                let is = |of: &&str| of.starts_with(name);
                if is(&"command") {
                    return Some(line(args));
                }
                if ["file", "encodedcommand"].iter().any(is) {
                    return None;
                }
                if !BARE.iter().any(is) {
                    args.next();
                }
            }
            // "-lc" too; what follows the command is its own arguments.
            _ if SHELLS.contains(&shell) => {
                let option = arg.strip_prefix('-')?;
                match option.chars().last()? {
                    'c' if !option.starts_with('-') => return args.next().cloned(),
                    'o' | 'O' if !option.starts_with('-') => _ = args.next(),
                    _ if option.ends_with("-file") || option == "-rcfile" => _ = args.next(),
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    None
}

/// The commands of a shell's `line`, each in its words, without those that only lead to the next
/// ([`BEFORE`]) and without the variables set for one. None of a line that says more than words,
/// quotes and signs between commands (an escape, a command in a command): what a value ends with
/// there could be taken for a program.
fn commands_in(line: &str) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let (mut word, mut begun, mut quote) = (String::new(), false, None);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().unwrap_or('x');
        if "`(^".contains(c) || c == '\\' && (next.is_whitespace() || "\"'&|;".contains(next)) {
            return Vec::new();
        }
        let parts = quote.is_none() && "&|;\n".contains(c);
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => (quote, begun) = (Some(c), true),
            None if parts || c.is_whitespace() => {
                if std::mem::take(&mut begun) {
                    commands.last_mut().unwrap().push(std::mem::take(&mut word));
                }
            }
            _ => {
                begun = true;
                word.push(c);
            }
        }
        if parts {
            commands.push(Vec::new());
        }
    }
    if quote.is_some() {
        return Vec::new();
    }
    if begun {
        commands.last_mut().unwrap().push(word);
    }
    let is = |word: &str, of: &[&str]| of.contains(&word.to_lowercase().as_str());
    let sets = |word: &str| {
        let name = word.split_once('=').map_or("", |(name, _)| name);
        !name.is_empty() && name.chars().all(|c| c == '_' || c.is_alphanumeric())
    };
    for command in &mut commands {
        let lead = command.iter().take_while(|word| sets(word) || is(word, &STARTS)).count();
        command.drain(..lead);
    }
    // PowerShell sets a variable with a command of its own.
    let runs = |first: &String| !first.starts_with('$') && !is(first, &BEFORE);
    commands.retain(|command| command.first().is_some_and(runs));
    commands
}

fn named<'a>(program: &str, rest: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut name = program.to_owned();
    let mut last = program;
    for word in rest.take(WORDS) {
        let Some(word) = plain(word).filter(|_| !tells_a_secret(last)) else { break };
        if name.len() + 1 + word.len() > AGENT_PANE_NAME_LEN {
            break;
        }
        name = format!("{name} {word}");
        last = word;
    }
    Some(name)
}

/// What the script at `path` is called, where it is one of an installed package: its file, or the
/// package where that says nothing (`cli.js`).
fn installed(path: &str) -> Option<String> {
    let says_nothing = |name: &str| ENTRIES.contains(&name.to_lowercase().as_str());
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    let package = &parts[parts.iter().rposition(|part| *part == "node_modules")? + 1..];
    let script = program_name(path)?;
    if !says_nothing(&script) {
        return Some(script.strip_suffix("-cli").unwrap_or(&script).to_owned());
    }
    // `@scope/name`, or the scope of a package that is called `cli` too.
    let name = match package {
        [scope, name, ..] if scope.starts_with('@') && says_nothing(name) => &scope[1..],
        [scope, name, ..] if scope.starts_with('@') => name,
        [name, ..] => name,
        [] => return None,
    };
    program_name(name)
}

/// `args` with the script a runner was given as the file it is, which `real` finds. npm puts a link into
/// `bin` on macOS and Linux: `node /usr/local/bin/opencode` says nothing of the package behind it. Only
/// for a path from the root: where any other starts is not known here.
pub fn behind_link(
    mut args: Vec<String>,
    real: impl FnOnce(&str) -> Option<String>,
) -> Vec<String> {
    if let [runner, script, ..] = args.as_mut_slice()
        && program_name(runner).is_some_and(|of| RUNNERS.contains(&of.to_lowercase().as_str()))
        && script.starts_with('/')
        && installed(script).is_none()
        && let Some(file) = real(script)
    {
        *script = file;
    }
    args
}

/// The last part of a path.
fn file(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// What the program at `path` is called: its file without what says how it runs.
fn program_name(path: &str) -> Option<String> {
    let name = file(path.trim_matches('"')).trim_start_matches('-');
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    let runs = ["exe", "com", "cmd", "bat", "ps1", "js", "cjs", "mjs"];
    let name = if runs.contains(&end.to_lowercase().as_str()) { stem } else { name };
    let fits = !name.is_empty() && name.chars().count() <= WORD_LEN && name.chars().all(is_plain);
    fits.then(|| name.to_owned())
}

/// The program that `line` begins with by its file, and what follows it. Blanks may be in its path,
/// which nothing quotes any more: a program by its name alone has none, nor does a second path belong
/// to the first.
fn file_at(line: &str) -> Option<(String, String)> {
    let line = line.replace('"', "");
    let line = line.trim_start_matches(['&', ' ']);
    let lower = line.to_ascii_lowercase();
    let ends = [".cmd", ".bat", ".exe"].iter().filter_map(|e| Some(lower.find(e)? + e.len()));
    let end =
        ends.min().filter(|&end| lower[end..].chars().next().is_none_or(char::is_whitespace))?;
    let mut parts = line[..end].split_whitespace();
    let path = parts.next()?.contains(['\\', '/']);
    let more = |part: &str| path && !part.contains(':') && !part.starts_with(['\\', '/', '-']);
    let one = parts.all(more);
    Some((program_name(&line[..end]).filter(|_| one)?, line[end..].to_owned()))
}

fn is_plain(c: char) -> bool {
    c.is_alphanumeric() || "._-:/+".contains(c)
}

/// `word` where it says what a command does: no option, no address, nothing that could open
/// anything. A path by its last part.
fn plain(word: &str) -> Option<&str> {
    let path = word.contains('\\') || word.starts_with(['/', '.', '~']);
    // `/n` is an option too, and `//` an address or a share.
    let option = word.starts_with('-') || word.starts_with('/') && !word[1..].contains('/');
    if option || word.contains("//") || word.starts_with("\\\\") {
        return None;
    }
    let word = if path { file(word) } else { word };
    let fits = !word.is_empty() && word.chars().count() <= WORD_LEN && word.chars().all(is_plain);
    (fits && !is_key(word) && !has_password(word)).then_some(word)
}

/// Whether `word` looks made by a machine, or like a password: letters and digits in no order a
/// person types.
fn is_key(word: &str) -> bool {
    let has = |of: fn(&char) -> bool| word.chars().any(|c| of(&c));
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let capitals = has(|c| c.is_uppercase());
    let hex = word.len() >= 10 && word.chars().all(|c| c.is_ascii_hexdigit());
    let long = word.len() >= 8 && capitals || word.len() >= 16;
    digits > 0 && (hex || long || digits >= 6 || word.split(SIGNS).any(is_woven))
}

/// The signs that part the words of a name.
const SIGNS: [char; 6] = ['.', '_', '-', ':', '/', '+'];

/// Whether letters and digits change places in `part` more often than in a name ("k8s", "x64"):
/// "s3cr3t", "a8f3k2m9".
fn is_woven(part: &str) -> bool {
    let digits: Vec<bool> = part.chars().map(|c| c.is_ascii_digit()).collect();
    digits.windows(2).filter(|two| two[0] != two[1]).count() > 2
}

/// Whether `word` is a user with a password behind it: "admin:hunter2", not "build:dev".
fn has_password(word: &str) -> bool {
    word.split_once(':').is_some_and(|(_, rest)| {
        rest.chars().any(|c| c.is_ascii_digit()) && rest.chars().any(char::is_alphabetic)
    })
}

/// `text` (a title, or what somebody asked first) without the words that could open something: it
/// names a pane, a worktree and even its branch, which may be pushed. An address with a user in it,
/// and what a machine made.
pub fn without_keys(text: &str) -> String {
    let made = |part: &str| part.len() >= 16 && part.contains(|c: char| c.is_ascii_digit());
    let opens = |word: &&str| {
        let host = word.split_once("//").and_then(|(_, rest)| rest.split(['/', '?']).next());
        host.is_some_and(|host| host.contains('@'))
            || word.split(|c: char| !c.is_ascii_alphanumeric()).any(made)
    };
    text.split_whitespace().filter(|word| !opens(word)).collect::<Vec<_>>().join(" ")
}

/// Whether what follows `word` may be the secret itself: `passwd`, `login`, `token`.
fn tells_a_secret(word: &str) -> bool {
    let word = word.to_lowercase();
    ["pass", "pwd", "token", "secret", "key", "login", "auth"].iter().any(|w| word.contains(w))
}

/// The arguments of a Windows command line, as a program there takes it apart: blanks part them but
/// between quotes, and a `\` before a quote makes that one a character.
pub fn split_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let (mut begun, mut quoted) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => {
                begun = true;
                arg.extend(chars.next());
            }
            '"' => {
                begun = true;
                quoted = !quoted;
            }
            ' ' | '\t' if !quoted => {
                if std::mem::take(&mut begun) {
                    args.push(std::mem::take(&mut arg));
                }
            }
            c => {
                begun = true;
                arg.push(c);
            }
        }
    }
    if begun {
        args.push(arg);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(args: &[&str]) -> Option<String> {
        command_name(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_command_is_its_program_and_its_first_plain_words() {
        let npm = r"C:\Program Files\nodejs\node_modules\npm\bin\npm-cli.js";
        let node = r"C:\Program Files\nodejs\node.exe";
        for (args, want) in [
            (&[node, npm, "run", "dev"][..], "npm run dev"),
            (&["node", "/w/node_modules/vite/bin/vite.js", "--port", "3"], "vite"),
            (&["node", "server.js"], "node server.js"),
            (&["node", "/w/node_modules/@angular/cli/bin/ng.js", "serve"], "ng serve"),
            (&["node", "/w/node_modules/@tailwindcss/cli/dist/index.mjs", "-w"], "tailwindcss"),
            (&["node", "/w/node_modules/wrangler/bin/cli.js", "dev"], "wrangler dev"),
            (&["/usr/bin/cargo", "test", "-p", "core"], "cargo test"),
            (&["python", "/home/u/app/manage.py", "runserver"], "python manage.py runserver"),
            (&["docker", "compose", "up", "web"], "docker compose up"),
            (&["-zsh"], "zsh"),
            (&["ping", "/n", "4", "host"], "ping"),
            (&["git", "switch", "feature/login"], "git switch feature/login"),
            (&["cmd.exe", "/d", "/c", r"C:\My tools\gradlew.bat build -x lint"], "gradlew build"),
            (&["cmd", "/k"], "cmd"),
            (&["cmd", "/c", "npm", "run", "dev"], "npm run dev"),
            (&["cmd.exe", "/d", "/s", "/c", "npm run dev -- --port 3"], "npm run dev"),
            (&["cmd", "/c", "cd web && call npm run dev"], "npm run dev"),
            (&["npm.cmd", "run", "dev"], "npm run dev"),
            (&["cmd", "/c", "npx.cmd vite"], "npx vite"),
            (&["powershell", "-NoProfile", "-Command", "npm", "test"], "npm test"),
            (&["pwsh.exe", "-c", "$env:CI='1'; & npm test"], "npm test"),
            (&["bash", "-c", "npm test"], "npm test"),
            (&["bash", "-lc", "PORT=3 exec npm run dev", "x"], "npm run dev"),
            (&["sh", "-c", "bash -c 'cargo test'"], "cargo test"),
            (&["bash", "build.sh"], "bash build.sh"),
            (&["bash", "--norc", "-eo", "pipefail", "-c", "npm test"], "npm test"),
            (&["pwsh", "-ExecutionPolicy", "Bypass", "-c", "npm test"], "npm test"),
            (
                &["powershell", "-Command", r"& C:\Program Files\nodejs\npm.cmd run dev"],
                "npm run dev",
            ),
            (&["cmd", "/c", "C:\\My tools\\serve.exe", "--port", "3"], "serve"),
            (&["cmd", "/c", "C:\\w\\deploy C:\\w\\prices.bat"], "deploy prices.bat"),
            (&["cmd", "/c", "deploy C:\\w\\prices.bat"], "deploy prices.bat"),
            (&["bash", "-c", "cd web"], "bash"),
            (&["npm", "run", "build:e2e-x64"], "npm run"),
            (&["npm", "run", "build:dev"], "npm run build:dev"),
            (&["helm", "k8s-x86_64"], "helm k8s-x86_64"),
        ] {
            assert_eq!(name(args).as_deref(), Some(want), "{args:?}");
        }
        assert_eq!(name(&[r"\??\C:\WINDOWS\system32\conhost.exe", "0x4"]), None);
        assert_eq!(name(&[]), None);
        let long = name(&["a-program-with-a-name", "a-long-first-word", "and-second-word"]);
        assert_eq!(long.as_deref(), Some("a-program-with-a-name a-long-first-word"));
    }

    /// WHEN node runs an agent by the link npm made for it THEN it is that agent, and no other script
    /// becomes one.
    #[test]
    fn a_script_behind_a_link_goes_by_its_package() {
        let agent = |args: &[&str], file: Option<&str>| {
            let args = args.iter().map(|arg| arg.to_string()).collect();
            let name = command_name(&behind_link(args, |_| file.map(str::to_owned)))?;
            crate::agents::of_line(&name).map(|def| def.id)
        };
        let link = "/usr/local/bin/opencode";
        let package = Some("/usr/local/lib/node_modules/opencode-ai/bin/opencode");
        for args in [&["node", link][..], &["node", link, "serve"], &["/opt/bun", link]] {
            assert_eq!(agent(args, package), Some("opencode"), "{args:?}");
        }
        // One in a package is known without its link, wherever that leads.
        let own = Some("/home/u/src/opencode.js");
        assert_eq!(agent(&["node", "/w/node_modules/.bin/opencode"], own), Some("opencode"));
        for (args, file) in [
            (&["node", link][..], own),
            (&["node", link], None),
            (&["node", link], Some("/usr/local/lib/node_modules/serve/build/main.js")),
            (&["node", "opencode"], package),
            (&["node", "--check", link], package),
            (&["vim", link], package),
            (&["node"], package),
            (&[], package),
        ] {
            assert_eq!(agent(args, file), None, "{args:?} {file:?}");
        }
    }

    #[test]
    fn nothing_that_could_open_anything_is_in_a_name() {
        for args in [
            &["deploy", "ghp_16C7e42F292c6912E7710c838347Ae178B4a"][..],
            &["deploy", "9f86d081884c7d65"],
            &["deploy", "Tr0ub4dor3"],
            &["deploy", "https://user:pw@host/x.git"],
            &["deploy", "user:pw@host"],
            &["deploy", "TOKEN=abc"],
            &["deploy", "--password", "hunter2"],
            &["deploy", "123456"],
            &["deploy", "a\u{202e}b"],
            &["deploy", r"\\host\share"],
            &["deploy", "s3cr3t"],
            &["deploy", "a8f3k2m9"],
            &["deploy", "JBSW2DPE"],
            &["deploy", "admin:hunter2"],
        ] {
            assert_eq!(name(args).as_deref(), Some("deploy"), "{args:?}");
        }
        // Nor of what a shell was given to run.
        for (args, want) in [
            (&["bash", "-c", "deploy --password hunter2"][..], "deploy"),
            (&["bash", "-c", "PASS='my hunter2 word' deploy s3cr3t"], "deploy"),
            (&["bash", "-c", "TOKEN=\"a b\" deploy ghp_16C7e42F292c6912E7710c838347"], "deploy"),
            (&["bash", "-c", "PASS='hunter2 deploy"], "bash"),
            (&["bash", "-c", "PASS=my\\ hunter2 deploy"], "bash"),
            (&["bash", "-c", "PASS=\"a\\\" hunter2 b\" deploy"], "bash"),
            (&["bash", "-c", "PASS=$(vault read hunter2) deploy"], "bash"),
            (&["cmd", "/c", "set P=a^&hunter2&deploy"], "cmd"),
            (&["cmd", "/c", "set TOKEN=abc&& deploy user:pw@host"], "deploy"),
            (&["powershell", "-Command", "$env:TOKEN = 'hunter2'; deploy"], "deploy"),
            (&["powershell", "-EncodedCommand", "aHVudGVyMg=="], "powershell"),
            // A script's own options are none of its shell's.
            (&["bash", "--rcfile", "x", "deploy.sh", "-c", "hunter2"], "bash"),
            (
                &["powershell", "-ep", "Bypass", "-File", "deploy.ps1", "-c", "hunter2"],
                "powershell",
            ),
            (&["powershell", "deploy.ps1", "-c", "hunter2"], "powershell deploy.ps1"),
            (&["cmd", "/k", "deploy", "/c", "hunter2"], "cmd"),
            (&["cmd", "/c", "deploy --with hunter2.exe"], "deploy"),
        ] {
            assert_eq!(name(args).as_deref(), Some(want), "{args:?}");
        }
        assert_eq!(name(&["vault", "login", "hunter2"]).as_deref(), Some("vault login"));
        assert_eq!(name(&["sshpass", "hunter2", "ssh"]).as_deref(), Some("sshpass"));
    }

    #[test]
    fn a_title_goes_without_what_could_open_something() {
        for (title, want) in [
            ("Fix the login redirect", "Fix the login redirect"),
            ("Push to https://mara:pw@host/x.git now", "Push to now"),
            ("Use ghp_16C7e42F292c6912E7710c838347Ae178B4a, then test", "Use then test"),
            (
                "Read https://example.test/docs/2026-12-25",
                "Read https://example.test/docs/2026-12-25",
            ),
            ("with token=\"0123456789abcdef0123\"", "with"),
            ("Move crates/core/src/base64_encode.rs", "Move crates/core/src/base64_encode.rs"),
            ("Cut release-2026-12-25", "Cut release-2026-12-25"),
            ("Add https://x.test/@scope/name", "Add https://x.test/@scope/name"),
            (
                "\u{7b2c}3\u{56db}\u{534a}\u{671f}\u{306e}\u{58f2}\u{4e0a}",
                "\u{7b2c}3\u{56db}\u{534a}\u{671f}\u{306e}\u{58f2}\u{4e0a}",
            ),
            ("Upgrade node 18 to 22, issue 1234", "Upgrade node 18 to 22, issue 1234"),
        ] {
            assert_eq!(without_keys(title), want);
        }
    }

    #[test]
    fn a_windows_line_is_taken_apart_at_its_blanks() {
        let line = r#""C:\Program Files\nodejs\node.exe"  "a b" c\"d "" e\f"#;
        let want = [r"C:\Program Files\nodejs\node.exe", "a b", "c\"d", "", r"e\f"];
        assert_eq!(split_line(line), want);
        assert!(split_line("  ").is_empty());
    }
}
