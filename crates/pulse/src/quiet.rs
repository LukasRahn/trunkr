//! When a command that an agent waits for has gone quiet: it runs on, but neither it nor anything it
//! started has done a thing for [`AFTER_MS`].
//!
//! A false alarm is worse than none, so it is said only of a command whose programs are known and used
//! no processor time to speak of between two looks ([`IDLES`]). One more program, one less, or the least work of any
//! of them begins the time anew; so does that of one nobody can say whose it is, if it was there when
//! the command's own last moved: one that stands still starts nothing. Where the system does not say,
//! there is nothing to say. A command that is there to wait ([`waits_by_itself`]) is never quiet.

use std::collections::BTreeMap;

/// How long nothing may have moved before it is said: soon enough to be of use where the agent itself
/// ends a command after ten minutes.
pub const AFTER_MS: u64 = 5 * 60_000;

/// One program of the command, as a look saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub pid: u32,
    /// When it began, in the system's own units: with the id it is that one for good.
    pub start: u64,
    /// The processor time it used so far, in any unit that only grows.
    pub used: u64,
}

/// What a look saw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Programs {
    /// The command's.
    pub own: Vec<Seen>,
    /// Those that began since the command did and lost the one that started them, and nothing says who
    /// that was: each with what it started itself, whose time counts as its own.
    pub lost: Vec<Seen>,
}

/// Processor time by program, in the system's own small steps ([`Seen::used`]).
type Times = BTreeMap<(u32, u64), u64>;

/// What a program that only stands there may use between two looks: its own timers, or a busy computer
/// that moves its memory. Some ten milliseconds in half a minute.
const IDLES: u64 = 3;

/// Whether these are the same programs, and none of them worked.
fn still(was: &Times, are: &Times) -> bool {
    was.len() == are.len()
        && was.iter().zip(are).all(|((a, was), (b, is))| a == b && is.wrapping_sub(*was) <= IDLES)
}

fn times(programs: &[Seen]) -> Times {
    programs.iter().map(|p| ((p.pid, p.start), p.used)).collect()
}

/// The looks at one command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quiet {
    own: Times,
    /// Of the lost ones those that were there when its own last moved: any of them may be its.
    lost: Times,
    since: Option<u64>,
}

impl Quiet {
    /// A look at `now` (ms) saw these; `None`, or none of its own: nobody can say.
    pub fn look(&mut self, now: u64, programs: Option<&Programs>) {
        let Some(programs) = programs.filter(|programs| !programs.own.is_empty()) else {
            return *self = Quiet::default();
        };
        let (own, lost) = (times(&programs.own), times(&programs.lost));
        if !still(&self.own, &own) {
            return *self = Quiet { own, lost, since: Some(now) };
        }
        let lost: Times = lost.into_iter().filter(|(p, _)| self.lost.contains_key(p)).collect();
        if !still(&self.lost, &lost) {
            self.since = Some(now);
        }
        (self.own, self.lost) = (own, lost);
    }

    /// Since when (ms) nothing of it moved, once that is long enough to say.
    pub fn since(&self, now: u64) -> Option<u64> {
        self.since.filter(|since| now.saturating_sub(*since) >= AFTER_MS)
    }

    /// Its programs of the last look, by id and start.
    pub fn programs(&self) -> Vec<(u32, u64)> {
        self.own.keys().copied().collect()
    }
}

/// Words of a command that stands still on purpose, or whose work is done elsewhere: on another
/// computer, or by a service that ran here before.
const WAITS: [&str; 38] = [
    "sleep",
    "start-sleep",
    "timeout",
    "wait",
    "wait-process",
    "wait-job",
    "watch",
    "--watch",
    "--wait",
    "-wait",
    "wait-on",
    "ssh",
    "scp",
    "rsync",
    "ansible",
    "ansible-playbook",
    "psql",
    "mysql",
    "sqlcmd",
    "gh",
    "aws",
    "az",
    "gcloud",
    "docker",
    "docker-compose",
    "podman",
    "kubectl",
    "helm",
    "terraform",
    "pulumi",
    "wsl",
    "gradle",
    "gradlew",
    "mvnd",
    "bazel",
    "bazelisk",
    "buck2",
    "adb",
];

/// Whether `command` waits by itself: for a time, another program, or another computer. Not one that
/// never ends, as a server: who waits for that waits in vain.
pub fn waits_by_itself(command: &str) -> bool {
    let words = command.split(|c: char| c.is_whitespace() || ";&|()'\"`={}:".contains(c));
    // As a program is named: without its folder and its ending.
    let name = |word: &str| {
        let word = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
        let ending = [".exe", ".bat", ".cmd"].into_iter().find_map(|end| word.strip_suffix(end));
        ending.map(str::to_owned).unwrap_or(word)
    };
    words.map(name).any(|word| WAITS.contains(&word.as_str()))
}

/// For how long, in a word: "quiet 8m".
pub fn short(quiet_ms: u64) -> String {
    format!("quiet {}", crate::display::age(quiet_ms))
}

/// The same with the command: "quiet for 8 min: npm test".
pub fn line(quiet_ms: u64, command: &str) -> String {
    let long = match quiet_ms / 60_000 {
        minutes @ 0..=99 => format!("{minutes} min"),
        minutes => format!("{} h", minutes / 60),
    };
    format!("quiet for {long}: {command}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn seen(pid: u32, used: u64) -> Seen {
        Seen { pid, start: 7, used }
    }

    fn own(own: &[Seen]) -> Programs {
        Programs { own: own.to_vec(), lost: Vec::new() }
    }

    #[test]
    fn a_command_is_quiet_once_nothing_of_it_moved_for_long() {
        let mut quiet = Quiet::default();
        for minute in 0..5 {
            quiet.look(minute * MIN, Some(&own(&[seen(1, 40), seen(2, 9)])));
            assert_eq!(quiet.since(minute * MIN), None, "minute {minute}");
        }
        quiet.look(5 * MIN, Some(&own(&[seen(2, 9), seen(1, 40)])));
        assert_eq!(quiet.since(5 * MIN), Some(0));
        assert_eq!(quiet.programs(), [(1, 7), (2, 7)]);
    }

    #[test]
    fn the_least_work_begins_the_time_anew() {
        let all = own(&[seen(1, 40), seen(2, 9)]);
        let moved: [&[Seen]; 4] = [
            &[seen(1, 44), seen(2, 9)],
            &[seen(1, 40)],
            &[seen(1, 40), seen(2, 9), seen(3, 0)],
            &[seen(1, 40), Seen { start: 8, ..seen(2, 9) }],
        ];
        for next in moved {
            let mut quiet = Quiet::default();
            quiet.look(0, Some(&all));
            quiet.look(9 * MIN, Some(&own(next)));
            assert_eq!(quiet.since(9 * MIN), None, "{next:?}");
            quiet.look(17 * MIN, Some(&own(next)));
            assert_eq!(quiet.since(17 * MIN), Some(9 * MIN));
        }
    }

    /// Its own timers are no work, however long they add up.
    #[test]
    fn a_program_that_only_stands_there_is_quiet() {
        let mut quiet = Quiet::default();
        for minute in 0..=8 {
            quiet.look(minute * MIN, Some(&own(&[seen(1, 40 + IDLES * minute)])));
        }
        assert_eq!(quiet.since(8 * MIN), Some(0));
    }

    /// One that may be the command's holds it back, but not one that began when that stood still:
    /// others work here too.
    #[test]
    fn only_a_lost_one_that_was_there_then_counts() {
        let with =
            |used: u64, lost: &[Seen]| Programs { own: vec![seen(1, used)], lost: lost.to_vec() };
        let mut quiet = Quiet::default();
        quiet.look(0, Some(&with(40, &[seen(5, 3)])));
        for minute in 1..=8 {
            quiet.look(minute * MIN, Some(&with(40, &[seen(5, 3), seen(6, 9 * minute)])));
        }
        assert_eq!(quiet.since(8 * MIN), Some(0));
        quiet.look(9 * MIN, Some(&with(40, &[seen(5, 7), seen(6, 9)])));
        assert_eq!(quiet.since(9 * MIN), None, "the one that was there worked");
        quiet.look(10 * MIN, Some(&with(40, &[seen(6, 10)])));
        assert_eq!(quiet.since(14 * MIN), None, "it ended");
        assert_eq!(quiet.since(15 * MIN), Some(10 * MIN));
        // The command moves: whatever is there now may be its.
        quiet.look(19 * MIN, Some(&with(44, &[seen(6, 11)])));
        quiet.look(27 * MIN, Some(&with(44, &[seen(6, 15)])));
        assert_eq!(quiet.since(27 * MIN), None);
    }

    #[test]
    fn nobody_says_what_the_system_does_not() {
        let mut quiet = Quiet::default();
        quiet.look(0, Some(&own(&[seen(1, 40)])));
        quiet.look(9 * MIN, None);
        assert_eq!(quiet.since(9 * MIN), None);
        quiet.look(20 * MIN, Some(&Programs { own: Vec::new(), lost: vec![seen(1, 40)] }));
        assert_eq!(quiet.since(20 * MIN), None);
    }

    #[test]
    fn a_command_that_waits_is_left_alone() {
        for command in [
            "sleep 600",
            "npm run build; Start-Sleep -Seconds 900",
            "gh pr checks 12 --watch",
            "ssh box make all",
            "docker build .",
            "psql -c 'vacuum full'",
            "gcloud builds submit",
            "npx wait-on http://localhost:5173",
            "wsl.exe make test",
            "./gradlew.bat test",
            "/usr/bin/ssh box uptime",
        ] {
            assert!(waits_by_itself(command), "{command}");
        }
        for command in ["npm test | tail -20", "npm run dev", "node sleepy.js", "make install"] {
            assert!(!waits_by_itself(command), "{command}");
        }
    }

    #[test]
    fn the_line_says_how_long_and_which() {
        assert_eq!(line(8 * MIN + 59_000, "npm test"), "quiet for 8 min: npm test");
        assert_eq!(line(130 * MIN, "npm test"), "quiet for 2 h: npm test");
        assert_eq!(short(8 * MIN), "quiet 8m");
        assert_eq!(short(130 * MIN), "quiet 2h");
    }
}
