//! Claude Code's permission mode as part of a start command (#681): `claude --permission-mode
//! plan`. The pick is written into the command line itself, so what runs is what the field shows,
//! a resume still appends to it, and #500's confirmation sees the whole command
//! (`confirmed_commands`): a mode synced in from another device waits for a click like any other
//! command, one picked here is the user's own.

/// `(mode, label)`, as the menu lists them. `""` is no flag: Claude Code's own default.
pub const MODES: [(&str, &str); 7] = [
    ("", "Default"),
    ("manual", "Manual"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("auto", "Auto"),
    ("dontAsk", "Don't ask"),
    (BYPASS, "Bypass permissions"),
];

/// The mode that skips every permission question: picked only after a warning.
pub const BYPASS: &str = "bypassPermissions";

/// What the agent may do in `mode`, one of [`MODES`], in a few words.
pub fn about(mode: &str) -> &'static str {
    match mode {
        "manual" => "Asks before every edit and command",
        "acceptEdits" => "Edits files without asking",
        "plan" => "Looks and plans, changes nothing",
        "auto" => "Works alone; only risky steps are checked",
        "dontAsk" => "Does only what you allowed before",
        BYPASS => "Runs everything and never asks",
        _ => "As Claude Code's own settings say",
    }
}

/// What [`mode_of`] says when no one mode is true of the whole command (#727). None of [`MODES`],
/// so it ticks none and shows as it is.
pub const MIXED: &str = "Mixed";

const FLAG: &str = "--permission-mode";
/// The older spelling of [`BYPASS`].
const SKIP: &str = "--dangerously-skip-permissions";

/// A hidden flag of Claude Code's that sets a mode too, by rules of its own.
const INHERIT: &str = "--inherit-permission-mode";

/// Subcommands that start no session, so such a line has no mode. One not listed reads as a
/// `claude` line that cannot be read.
const NO_SESSION: [&str; 9] =
    ["auth", "doctor", "install", "mcp", "plugin", "plugins", "setup-token", "update", "upgrade"];

/// What Claude Code's program is called.
const PROGRAMS: [&str; 5] = ["claude", "claude.exe", "claude.cmd", "claude.ps1", "claude-code"];

/// The words after `claude` of a line of plain words (the resume's rule in
/// `trunkr_pulse::agent_session`): no quote, `&&`, `|` or `$`, so a word is a word. Only a blank
/// or a tab parts two: a shell takes any other space as part of the word.
fn claude_words(line: &str) -> Option<Vec<&str>> {
    let plain = |w: &str| w.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@+=:,./-".contains(&b));
    let words: Vec<&str> = line.trim().split([' ', '\t']).filter(|w| !w.is_empty()).collect();
    (words.first() == Some(&"claude") && words.iter().all(|w| plain(w)))
        .then(|| words[1..].to_vec())
}

/// [`claude_words`] of a line that starts a session whose mode can be read: only flags after
/// `claude` (`claude update` is no session), and neither a `--`, after which a flag is prompt
/// text, nor [`INHERIT`].
fn claude_args(line: &str) -> Option<Vec<&str>> {
    claude_words(line).filter(|args| {
        args.first().is_none_or(|w| w.starts_with('-'))
            && !args.iter().any(|w| *w == "--" || w.starts_with(INHERIT))
    })
}

/// The value after `--permission-mode`: none when the next word is another flag.
fn value<'a>(next: Option<&&'a str>) -> Option<&'a str> {
    next.copied().filter(|v| !v.starts_with('-'))
}

/// The mode `args` pick, as Claude Code reads them: [`SKIP`] wins wherever it stands, and `default`
/// is `manual`. [`MIXED`] for two modes, as the last is not sure to be a flag of its own (it can be
/// another flag's value).
fn mode_in<'a>(args: &[&'a str]) -> &'a str {
    if args.contains(&SKIP) {
        return BYPASS;
    }
    let mut mode = "";
    for (i, w) in args.iter().enumerate() {
        let named =
            if *w == FLAG { value(args.get(i + 1)) } else { w.strip_prefix("--permission-mode=") };
        let Some(named) = named.map(|m| if m == "default" { "manual" } else { m }) else {
            continue;
        };
        if !mode.is_empty() && mode != named {
            return MIXED;
        }
        mode = named;
    }
    mode
}

/// Whether `line` seems to start Claude Code in any way, also one [`claude_args`] does not read.
/// A guess that errs towards yes: it only decides whether the chip may name one mode.
fn runs_claude(line: &str) -> bool {
    let subcommand = |words: Vec<&str>| words.first().is_some_and(|w| NO_SESSION.contains(w));
    if claude_words(line).is_some_and(subcommand) {
        return false;
    }
    line.split([';', '&', '|', '(', ')', '{', '}', '`'])
        .filter(|part| !part.trim_start().starts_with("cd "))
        .flat_map(|part| part.split(|c: char| c.is_whitespace() || "\"'<>".contains(c)))
        .filter_map(|word| word.rsplit(['/', '\\']).next())
        .any(|name| {
            // `npx …/claude-code@latest`, but not `ssh claude@host`.
            name.starts_with("claude-code@")
                || PROGRAMS.iter().any(|p| name.eq_ignore_ascii_case(p))
        })
}

/// The mode of every `claude` line of the command, `""` for none; [`MIXED`] when they differ or
/// one of them cannot be read; `None` when no line starts Claude Code in a way a mode can be
/// picked for (the picker then does not show).
pub fn mode_of(command: &str) -> Option<&str> {
    let mut modes = command.lines().filter_map(claude_args).map(|args| mode_in(&args));
    let first = modes.next()?;
    let unread = command.lines().any(|l| claude_args(l).is_none() && runs_claude(l));
    Some(if unread || modes.any(|m| m != first) { MIXED } else { first })
}

/// `command` with every `claude` line set to `mode` (`""`: no flag). A line in that mode already
/// stays as typed, like the other lines: the same text back means the pick changes nothing.
pub fn with_mode(command: &str, mode: &str) -> String {
    let line = |line: &str| {
        let Some(args) = claude_args(line).filter(|args| mode_in(args) != mode) else {
            return line.to_owned();
        };
        let mut out = vec!["claude"];
        if !mode.is_empty() {
            out.extend([FLAG, mode]);
        }
        let mut words = args.iter().peekable();
        while let Some(&w) = words.next() {
            if w == FLAG {
                if value(words.peek().copied()).is_some() {
                    words.next();
                }
            } else if !(w == SKIP || w.starts_with("--permission-mode=")) {
                out.push(w);
            }
        }
        out.join(" ")
    };
    command.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// A mode's label, or the mode itself for one the list does not have.
pub fn label(mode: &str) -> &str {
    MODES.iter().find(|(m, _)| *m == mode).map_or(mode, |&(_, l)| l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_claude_line_has_a_mode_to_pick() {
        assert_eq!(mode_of("claude"), Some(""), "plain claude is the default, as today");
        assert_eq!(mode_of("cd apps/web\n claude --model opus "), Some(""));
        assert_eq!(mode_of("claude --permission-mode plan"), Some("plan"));
        assert_eq!(mode_of("claude --permission-mode=acceptEdits"), Some("acceptEdits"));
        assert_eq!(mode_of("claude --dangerously-skip-permissions"), Some(BYPASS));
        assert_eq!(mode_of("claude --permission-mode --model opus"), Some(""), "no value");
        let none = ["", "codex", "npm run dev", "claude \"fix it\"", "claude && rm x", "claudex"];
        for none in none.into_iter().chain(["claude update", "claude mcp list"]) {
            assert_eq!(mode_of(none), None, "{none}");
        }
    }

    #[test]
    fn a_pick_rewrites_only_the_claude_lines_flag() {
        assert_eq!(with_mode("claude", "plan"), "claude --permission-mode plan");
        let before = "cd apps/web\nclaude --model opus --permission-mode plan\nnpm i";
        let after = with_mode(before, "acceptEdits");
        assert_eq!(after, "cd apps/web\nclaude --permission-mode acceptEdits --model opus\nnpm i");
        assert_eq!(mode_of(&after), Some("acceptEdits"));
        assert_eq!(with_mode(&after, ""), "cd apps/web\nclaude --model opus\nnpm i", "Default");
        let skip = with_mode("claude --dangerously-skip-permissions -c", "plan");
        assert_eq!(skip, "claude --permission-mode plan -c", "the old flag goes too");
        let bypass = with_mode("claude --permission-mode=auto", BYPASS);
        assert_eq!(bypass, "claude --permission-mode bypassPermissions");
        assert_eq!(with_mode("npm run dev", "plan"), "npm run dev", "no claude line, no change");
        let flag_after = with_mode("claude --permission-mode --model opus", "plan");
        assert_eq!(flag_after, "claude --permission-mode plan --model opus", "the next flag stays");
        assert_eq!(label("plan"), "Plan");
        assert_eq!(label("yolo"), "yolo", "one the list lacks shows as it is");
    }

    /// The chip's text for `command`, none without a chip.
    fn chip(command: &str) -> Option<&str> {
        mode_of(command).map(label)
    }

    #[test]
    fn a_pick_sets_each_claude_line_also_when_the_first_had_it() {
        let two = "claude --permission-mode plan\nclaude --dangerously-skip-permissions";
        let plan = "claude --permission-mode plan\nclaude --permission-mode plan";
        assert_eq!(with_mode(two, "plan"), plan);
        assert_eq!(chip(plan), Some("Plan"));
    }

    #[test]
    fn lines_that_differ_or_cannot_be_read_show_mixed() {
        for mixed in [
            "claude --permission-mode plan\nclaude --dangerously-skip-permissions",
            "claude --permission-mode plan\nclaude",
            "claude\nclaude --permission-mode plan",
            "claude --permission-mode bypassPermissions --permission-mode plan",
            // Lines that start Claude Code and are not read.
            "claude --permission-mode plan\nclaude \"fix it\"",
            "claude\ncd web && claude --dangerously-skip-permissions",
            "claude\ncd web&&claude --dangerously-skip-permissions",
            "claude\n& \"C:\\Program Files\\claude.exe\" --dangerously-skip-permissions",
            "claude\n~/.local/bin/claude",
            "claude\nCLAUDE.CMD --dangerously-skip-permissions",
            "claude\nclaude fix --dangerously-skip-permissions",
            "claude\nclaude agents --dangerously-skip-permissions",
            "claude\nclaude\u{a0}--dangerously-skip-permissions",
            "claude\nclaude --inherit-permission-mode bypassPermissions",
            "claude\nclaude -- fix",
            "claude\nnpx @anthropic-ai/claude-code --dangerously-skip-permissions",
            "claude\nnpx @anthropic-ai/claude-code@latest",
        ] {
            assert_eq!(chip(mixed), Some("Mixed"), "{mixed}");
        }
        for same in [
            "claude\nclaude --model opus",
            "claude\nnpm run dev && npm test",
            "cd claude\nclaude",
            "claude update\nclaude",
            "claude mcp list\nclaude",
            "code CLAUDE.md\nclaude",
            "ssh claude@host\nclaude",
        ] {
            assert_eq!(chip(same), Some("Default"), "{same}");
        }
    }

    /// What Claude Code 2.1.330 makes of the flags: the skip wins wherever it stands, and
    /// `default` is `manual`.
    #[test]
    fn a_line_reads_as_claude_code_reads_it() {
        let skip = "claude --dangerously-skip-permissions --permission-mode plan";
        assert_eq!(mode_of(skip), Some(BYPASS));
        assert_eq!(with_mode(skip, "plan"), "claude --permission-mode plan");
        assert_eq!(mode_of("claude --permission-mode default"), Some("manual"));
    }

    #[test]
    fn a_line_that_has_the_mode_stays_as_typed() {
        for (line, mode) in [
            ("claude  --model opus --permission-mode=plan", "plan"),
            ("claude --dangerously-skip-permissions --permission-mode plan", BYPASS),
            ("claude --permission-mode default", "manual"),
            (" claude --model opus ", ""),
        ] {
            assert_eq!(with_mode(line, mode), line);
        }
    }

    #[test]
    fn manual_and_dont_ask_are_offered() {
        for (mode, name) in [("manual", "Manual"), ("dontAsk", "Don't ask")] {
            assert!(MODES.contains(&(mode, name)), "{mode}");
            let picked = with_mode("claude", mode);
            assert_eq!(picked, format!("claude --permission-mode {mode}"));
            assert_eq!(chip(&picked), Some(name));
        }
    }
}
