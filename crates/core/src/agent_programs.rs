//! The version of an agent's program, and the newest there is: how each is read, and the maker's own
//! way from one to the other. Pure rules only, for the agents that can bring themselves up to date.
//!
//! What a program or a registry says is data: a version is three numbers and nothing else of it is
//! kept, shown or run. The command that updates comes from here alone.

use std::fmt;

use serde_json::Value;

/// More than any answer about the newest version holds: a line per channel.
pub const MAX_ANSWER: u64 = 64 * 1024;
/// How much of what a program says about itself is looked at.
const MAX_SAID: usize = 400;

/// Three numbers, as all of them count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version([u32; 3]);

impl Version {
    /// A plain `1.2.3`, a `v` before it or not. What follows a `-` or a `+` is a try of it.
    pub fn parse(word: &str) -> Option<Version> {
        let word = word.strip_prefix('v').unwrap_or(word);
        let numbers = word.split(['-', '+']).next()?;
        let mut parts = numbers.split('.').map(|part| {
            let digits = !part.is_empty() && part.len() <= 9;
            (digits && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse().ok())?
        });
        let version = Version([parts.next()??, parts.next()??, parts.next()??]);
        parts.next().is_none().then_some(version)
    }

    /// The version in what a program said when it was asked: the first there is.
    pub fn said(text: &str) -> Option<Version> {
        let head: String = text.chars().take(MAX_SAID).collect();
        head.split_whitespace().find_map(Version::parse)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// How the agents' makers number and update their programs.
#[derive(Debug, PartialEq, Eq)]
pub struct Maker {
    /// The agent's id in the catalog.
    pub agent: &'static str,
    /// Its package at the registry, which knows the newest one.
    package: &'static str,
    /// What its program is told to bring itself up to date.
    update: &'static str,
}

const MAKERS: [Maker; 3] = [
    Maker { agent: "claude", package: "@anthropic-ai/claude-code", update: "update" },
    Maker { agent: "codex", package: "@openai/codex", update: "update" },
    Maker { agent: "opencode", package: "opencode-ai", update: "upgrade" },
];

/// Where the newest versions are asked for.
pub const REGISTRY: &str = "https://registry.npmjs.org";

/// The maker of `agent`; `None`: it has no way of its own to update.
pub fn maker(agent: &str) -> Option<&'static Maker> {
    MAKERS.iter().find(|maker| maker.agent == agent)
}

impl Maker {
    /// Where `registry` says which one is the newest.
    pub fn address(&self, registry: &str) -> String {
        let package = self.package.replace('/', "%2f");
        format!("{}/-/package/{package}/dist-tags", registry.trim_end_matches('/'))
    }

    /// The line that updates it, started as `command`.
    pub fn update_line(&self, command: &str) -> String {
        format!("{command} {}", self.update)
    }
}

/// The newest version in the registry's `answer`; one that is a try, or anything else, is none.
pub fn newest(answer: &str) -> Option<Version> {
    let tags: Value = serde_json::from_str(answer).ok()?;
    let latest = tags.get("latest")?.as_str()?;
    let plain = latest.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    plain.then(|| Version::parse(latest)).flatten()
}

/// What is said of `older` agents that run a version before the installed one.
pub fn older_line(older: usize) -> String {
    match older {
        1 => "1 agent runs an older one".to_owned(),
        n => format!("{n} agents run an older one"),
    }
}

/// The label of the button that restarts `idle` of them.
pub fn restart_label(idle: usize) -> String {
    match idle {
        1 => "Restart 1 idle agent".to_owned(),
        n => format!("Restart {n} idle agents"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn a_program_says_its_version_in_its_own_way() {
        let said = |text: &str| Version::said(text).map(|v| v.to_string());
        assert_eq!(said("2.1.310 (Claude Code)\n").as_deref(), Some("2.1.310"));
        assert_eq!(said("codex-cli 0.166.0").as_deref(), Some("0.166.0"));
        assert_eq!(said("v1.0.3").as_deref(), Some("1.0.3"));
        assert_eq!(said("codex-cli 0.167.0-alpha.2").as_deref(), Some("0.167.0"));
        for text in ["", "error: unknown option", "1.2", "1.2.3.4", "1..2", "9999999999.1.1"] {
            assert_eq!(said(text), None, "{text}");
        }
        assert_eq!(said(&format!("{} 1.2.3", "x".repeat(MAX_SAID))), None, "far down");
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("2.1.310") > version("2.1.99"));
        assert!(version("0.166.0") < version("1.0.0"));
        assert_eq!(version("v1.2.3"), version("1.2.3"));
    }

    #[test]
    fn the_newest_is_the_registrys_plain_latest() {
        let of = |answer: &str| newest(answer).map(|v| v.to_string());
        let tags = r#"{"stable":"2.1.300","latest":"2.1.310","next":"2.1.312"}"#;
        assert_eq!(of(tags).as_deref(), Some("2.1.310"));
        for bad in [
            "",
            "[]",
            "{}",
            r#"{"latest":3}"#,
            r#"{"latest":"2.1.310-beta"}"#,
            r#"{"latest":"2.1.310; calc"}"#,
        ] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }

    #[test]
    fn each_maker_is_asked_and_updates_in_its_own_way() {
        let claude = maker("claude").unwrap();
        assert_eq!(
            claude.address(REGISTRY),
            "https://registry.npmjs.org/-/package/@anthropic-ai%2fclaude-code/dist-tags"
        );
        assert_eq!(claude.update_line("claude"), "claude update");
        assert_eq!(maker("opencode").unwrap().update_line("opencode"), "opencode upgrade");
        assert!(maker("gemini").is_none());
        for maker in &MAKERS {
            assert!(crate::agents::find(maker.agent).is_some(), "{}", maker.agent);
        }
    }
}
