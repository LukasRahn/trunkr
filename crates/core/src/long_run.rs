//! A command that ran for long in a terminal, for the line that tells of its end while the user is
//! elsewhere: "npm test · 2 min · failed". What a shell runs is looked at after output
//! ([`Watch::look`]); its next prompt says that the command is over.

use std::time::{Duration, SystemTime};

/// A command that ran for less is over before anybody goes elsewhere.
pub const LONG: Duration = Duration::from_secs(30);

/// A command that ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    /// As it names its pane: "npm test".
    pub command: String,
    pub took: Duration,
    /// Its shell said that it failed. Not every shell tells.
    pub failed: bool,
}

impl Ran {
    /// "2 min · failed", what stands behind the command.
    pub fn line(&self) -> String {
        let end = if self.failed { " \u{b7} failed" } else { "" };
        format!("{}{end}", said(self.took))
    }
}

/// "45 s", "2 min", "1 h 5 min".
fn said(took: Duration) -> String {
    let secs = took.as_secs();
    match (secs / 3600, secs % 3600 / 60) {
        (0, 0) => format!("{secs} s"),
        (0, min) => format!("{min} min"),
        (h, 0) => format!("{h} h"),
        (h, min) => format!("{h} h {min} min"),
    }
}

#[derive(Debug)]
struct Run {
    command: String,
    began: SystemTime,
    /// The prompt it was typed at, where the shell reports those.
    prompt: Option<SystemTime>,
}

/// What a shell runs, look by look.
#[derive(Debug, Default)]
pub struct Watch(Option<Run>);

impl Watch {
    /// What runs says itself when it is done: an agent.
    pub fn forget(&mut self) {
        self.0 = None;
    }

    /// The shell runs `runs` at `now`, with the time that was started where it is known; `prompt`:
    /// when it last showed one. Returns the command that is over, if it ran for long, and how long.
    /// `a && b` is one command: no prompt comes between the two.
    pub fn look(
        &mut self,
        runs: Option<(&str, Option<SystemTime>)>,
        prompt: Option<SystemTime>,
        now: SystemTime,
    ) -> Option<(String, Duration)> {
        let same = |run: &Run| runs.is_some() && run.prompt == prompt;
        let over = self.0.take_if(|run| !same(run));
        if let Some((command, started)) = runs {
            let began = started.unwrap_or(now);
            let run = self.0.get_or_insert(Run { command: String::new(), began, prompt });
            command.clone_into(&mut run.command);
        }
        let over = over?;
        // The look is a moment late; the prompt was there as it ended.
        let end = prompt.filter(|_| over.prompt != prompt).unwrap_or(now);
        let took = end.duration_since(over.began).unwrap_or_default();
        (took >= LONG).then_some((over.command, took))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// WHEN a command ran for more than 30 seconds and the prompt is back THEN its end is told once,
    /// with the time from its start to that prompt; a shorter one is not.
    #[test]
    fn a_long_command_is_told_once() {
        let mut w = Watch::default();
        let test = Some(("npm test", Some(at(101))));
        assert_eq!(w.look(test, Some(at(100)), at(103)), None);
        assert_eq!(w.look(test, Some(at(100)), at(150)), None);
        assert_eq!(w.look(None, Some(at(221)), at(222)), Some(("npm test".into(), secs(120))));
        assert_eq!(w.look(None, Some(at(221)), at(223)), None);
        w.look(Some(("git pull", None)), Some(at(221)), at(230));
        assert_eq!(w.look(None, Some(at(240)), at(241)), None);
    }

    /// WHEN a line runs two commands THEN they are one, by the name of the last; one typed at a new
    /// prompt is another, although no look saw the shell empty.
    #[test]
    fn a_line_is_one_command() {
        let mut w = Watch::default();
        w.look(Some(("cargo build", None)), Some(at(10)), at(12));
        assert_eq!(w.look(Some(("cargo test", None)), Some(at(10)), at(60)), None);
        let over = w.look(Some(("ls", Some(at(81)))), Some(at(80)), at(82));
        assert_eq!(over, Some(("cargo test".into(), secs(68))));
        assert_eq!(w.look(None, Some(at(83)), at(84)), None);
        // A shell that reports no prompt: the look that finds it empty.
        w.look(Some(("make", None)), None, at(100));
        assert_eq!(w.look(None, None, at(145)), Some(("make".into(), secs(45))));
        w.look(Some(("claude", None)), None, at(200));
        w.forget();
        assert_eq!(w.look(None, None, at(900)), None);
    }

    #[test]
    fn its_line_is_short() {
        let line = |secs: u64, failed| {
            Ran { command: "npm test".into(), took: Duration::from_secs(secs), failed }.line()
        };
        assert_eq!(line(45, false), "45 s");
        assert_eq!(line(130, true), "2 min \u{b7} failed");
        assert_eq!((line(3600, false), line(3900, false)), ("1 h".into(), "1 h 5 min".into()));
    }
}
