//! Agents go on after a restart. While they work it is written down who is at what
//! ([`note`]), as it changes and never what it is about. The next start of the app reads from it how
//! the last run ended ([`Ended`]) and what becomes of each of them ([`fate`]): one that was cut off
//! goes on by itself and hears what happened ([`words`]), one that waited for the user waits again,
//! and one that may not go on by itself says why ([`Why`]).
//!
//! Never blindly: what the agent's own record says counts too ([`record`]), as a terminal can have
//! run on without the app. After two ends within half an hour that nobody asked for, nobody goes on
//! by itself: what an agent did may have been the cause.

use serde_json::Value;

use crate::Agent;
use crate::agent_session::Thread;

pub mod note;
pub mod record;
pub mod server;
pub mod words;

use record::{Record, Said};

/// Two ends without a word this close to each other hold everybody back.
pub const CLOSE: u64 = 30 * 60_000;

/// How a run of the app says that it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Quit,
    /// For an update, or to start again.
    Update,
    /// The user signs out, or the computer goes down.
    Computer,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Quit,
    Update,
    /// The computer was shut down or restarted.
    Computer,
    /// The app was gone without a word: it crashed, or was killed.
    Crash,
    /// The computer was gone without a word: the power, or a restart that waited for nobody.
    PowerCut,
}

impl How {
    /// Without a word.
    pub fn hard(self) -> bool {
        matches!(self, How::Crash | How::PowerCut)
    }
}

/// The end of a run, `at` when (ms since the epoch); for one without a word that is the last sign of
/// life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    pub how: How,
    pub at: u64,
}

impl Ended {
    /// How the run ended that said `told` and wrote last at `written`. `boot`: when the computer
    /// started; `alive`: when anything of that run was last seen alive.
    pub fn of(told: Option<(Way, u64)>, written: u64, boot: u64, alive: u64) -> Ended {
        match told {
            Some((Way::Quit, at)) => Ended { how: How::Quit, at },
            Some((Way::Update, at)) => Ended { how: How::Update, at },
            Some((Way::Computer, at)) => Ended { how: How::Computer, at },
            None if boot > written => {
                Ended { how: How::PowerCut, at: written.max(alive).min(boot) }
            }
            None => Ended { how: How::Crash, at: written.max(alive) },
        }
    }

    /// The end of an agent whose terminal runs on without the app, and is gone now: only the
    /// computer's ended it. `alive`: when it was last seen alive. The time since `boot` says nothing
    /// of a sign-out, nor of a shutdown that Windows starts fast from.
    pub fn of_kept(self, boot: u64, alive: u64) -> Ended {
        let anew = boot > self.at;
        let at = self.at.max(if anew { alive.min(boot) } else { alive });
        match self.how {
            How::PowerCut => Ended { at, ..self },
            // It may have gone with the app, as at a kill of all there is.
            How::Crash if !anew => Ended { at, ..self },
            _ => Ended { how: How::Computer, at },
        }
    }
}

/// What an agent is at, as far as the next start has to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// Its turn runs.
    Works,
    /// Its turn is over, but subagents or commands it started run on, and it hears of their end.
    Runs,
    /// It waits for the user: a question, or their leave.
    Asks,
    /// Its plan is used up.
    Limit,
}

/// An agent at work when that was written down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The leaf of its pane.
    pub pane: String,
    pub thread: Thread,
    pub at: At,
    /// Since when (ms since the epoch).
    pub since: u64,
    /// Its subagents and its commands in the background, as far as the app sees them.
    pub agents: usize,
    pub commands: usize,
    /// It runs on without the app.
    pub kept: bool,
    /// An earlier end cut it off, and since then it waits for the user.
    pub waits: Option<Why>,
}

/// Why an agent that was at work does not go on by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Two hard ends within [`CLOSE`].
    Twice,
    /// The user wants to be asked.
    Setting,
    /// Its plan is used up.
    Limit,
    SignedOut,
    /// Its account cannot be used here.
    Account,
    /// Its folder is not there.
    Folder,
    /// Its start command waits for a yes.
    Command,
    /// Its agent did not start.
    Start,
    /// It went on, and its turn broke off with an error.
    Failed,
    /// The same, as nothing at the other end could be reached.
    Offline,
    /// It was told to go on and does nothing.
    Silent,
    /// It ran on after the app was gone and has ended since: it may have got done.
    Unseen,
    /// It waited for the user as an earlier run ended, and its question is on a card since.
    Asked,
}

impl Why {
    /// Every one with its name in the note, and what the user reads of it.
    pub const ALL: [(Why, &'static str, &'static str); 13] = [
        (Why::Twice, "twice", "Trunkr stopped hard twice within half an hour"),
        (Why::Setting, "setting", "Waits for your go"),
        (Why::Limit, "limit", "It stopped at its plan's limit"),
        (Why::SignedOut, "signed-out", "Signed out"),
        (Why::Account, "account", "Its account cannot be used"),
        (Why::Folder, "folder", "Its folder is not there"),
        (Why::Command, "command", "Its start command waits for your yes"),
        (Why::Start, "start", "It did not start"),
        (Why::Failed, "failed", "It broke off with an error"),
        (Why::Offline, "offline", "No connection"),
        (Why::Silent, "silent", "It has not gone on yet"),
        (Why::Unseen, "unseen", "It may have got done meanwhile"),
        (Why::Asked, "asked", "It waited for you when Trunkr stopped"),
    ];

    fn row(self) -> &'static (Why, &'static str, &'static str) {
        Why::ALL.iter().find(|(why, ..)| *why == self).expect("every reason has a row")
    }

    pub fn name(self) -> &'static str {
        self.row().1
    }

    pub fn from_name(name: &str) -> Option<Why> {
        Why::ALL.iter().find(|(_, one, _)| *one == name).map(|(why, ..)| *why)
    }

    /// In a few words, for the user.
    pub fn line(self) -> &'static str {
        self.row().2
    }

    /// What there is to say of it besides.
    pub fn about(self) -> Option<&'static str> {
        Some(match self {
            Why::Twice => "What agents do may be what stops it, so none goes on by itself",
            Why::Setting => "Settings \u{203a} Agents says to ask first",
            Why::Limit => "It has not gone on since",
            Why::Offline => "Its service could not be reached",
            Why::Silent => "It was told what happened and has done nothing since",
            Why::Unseen => "It ran on without Trunkr and has ended since",
            _ => return None,
        })
    }

    /// Whether only the user lets it go on: the others are looked at anew by each start.
    pub fn stands(self) -> bool {
        matches!(self, Why::Twice | Why::Setting | Why::Unseen | Why::Asked)
    }

    /// Whether it had begun to go on, and that turn broke off: what its record says of the turn's end
    /// is that, not that it got done.
    pub fn broke_off(self) -> bool {
        matches!(self, Why::Failed | Why::Offline | Why::SignedOut)
    }
}

/// Why a turn broke off whose error the agent calls `kind` and puts as `words`; `None`: with an error
/// like any other. Only what the user reads goes by it.
pub fn why_broke_off(kind: &str, words: &str) -> Option<Why> {
    // The kind alone also stands for somebody's leave that is missing.
    if kind == "authentication_failed" && words.contains("/login") {
        return Some(Why::SignedOut);
    }
    no_connection(words).then_some(Why::Offline)
}

/// Whether `error`, an agent's words on why its turn broke off, says that nobody could be reached.
pub fn no_connection(error: &str) -> bool {
    let error = error.to_lowercase();
    let known = [
        "unable to connect",
        "connection error",
        "connection refused",
        "connectionrefused",
        "error sending request",
        "stream disconnected",
        "failed to connect",
        "could not connect",
        "getaddrinfo",
        "enotfound",
        "econnrefused",
        "econnreset",
        "enetunreach",
        "etimedout",
        "dns error",
        "no internet",
    ];
    known.iter().any(|words| error.contains(words))
}

/// The user's "Go on after a restart".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GoOn {
    #[default]
    Itself,
    Ask,
    Never,
}

/// Its key in the settings.
pub const GO_ON_KEY: &str = "goOnAfterRestart";

impl GoOn {
    /// As the user picks from them, with what each is called.
    pub const ALL: [(GoOn, &'static str); 3] =
        [(GoOn::Itself, "By itself"), (GoOn::Ask, "Ask"), (GoOn::Never, "Never")];

    pub fn id(self) -> &'static str {
        match self {
            GoOn::Itself => "itself",
            GoOn::Ask => "ask",
            GoOn::Never => "never",
        }
    }

    /// As `settings` has it; absent or unknown: by itself.
    pub fn of(settings: Option<&Value>) -> GoOn {
        let id = settings.and_then(|s| s.get(GO_ON_KEY)?.as_str());
        [GoOn::Ask, GoOn::Never].into_iter().find(|go| Some(go.id()) == id).unwrap_or_default()
    }
}

/// What becomes of an agent that was at work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// It goes on by itself, and is told what happened.
    GoesOn,
    /// Its record has nothing of the turn the app saw begin: what the user sent it goes out again,
    /// and nothing else is said.
    Unread,
    /// It waits for the user as it did, with its question.
    Asked,
    /// It waits for the user's go.
    Waits(Why),
    /// It had got done, or nobody is to go on: it is as idle as any other.
    Idle,
}

/// Whether the run that `ended` did so without a word within [`CLOSE`] of a start that came after
/// such an end too: `hard` has when those starts were, the newest last. What the agents went on with
/// then may be what brings it down.
pub fn twice(ended: Ended, hard: &[u64]) -> bool {
    let after = hard.last();
    ended.how.hard() && after.is_some_and(|start| ended.at.saturating_sub(*start) <= CLOSE)
}

/// Whether the agent of `entry`, which ran on once the app was closed, may have got done there: only
/// OpenCode reads its own record.
fn ran_unseen(entry: &Entry, ended: Ended, own: Ended, till_now: bool) -> bool {
    let closed = matches!(ended.how, How::Quit | How::Update) && (till_now || own != ended);
    closed && !matches!(entry.thread.agent, Agent::Claude | Agent::Codex)
}

/// What becomes of `entry` at the start after the run that `ended`; `own`: what ended itself
/// ([`Ended::of_kept`]), and `till_now`: it ran on until this start ended it. `record`: what the
/// agent's own record says of its last turn.
pub fn fate(
    entry: &Entry,
    ended: Ended,
    own: Ended,
    record: Record,
    go_on: GoOn,
    twice: bool,
    till_now: bool,
) -> Fate {
    // Where it broke off, or came to its limit, that is the end it speaks of: the agent has yet to
    // get done.
    let broke = entry.at == At::Limit || entry.waits.is_some_and(Why::broke_off);
    let over = matches!(record.said, Said::Over | Said::Stopped).then_some(record.at);
    let over = over.filter(|at| !broke || *at > ended.at);
    let done = match entry.at {
        // The user's last word was to stop it, whatever ran on beside it.
        At::Runs if record.said == Said::Stopped => true,
        At::Runs if entry.kept => over.is_some_and(|at| at > ended.at.max(entry.since)),
        // What it waited for ended with the app, and so did it.
        At::Runs => false,
        At::Works | At::Asks | At::Limit => over.is_some_and(|at| at >= entry.since),
    };
    if done {
        return Fate::Idle;
    }
    if record.said == Said::Asks && record.at >= entry.since {
        return Fate::Asked;
    }
    match entry.at {
        At::Asks => return Fate::Asked,
        At::Limit if go_on != GoOn::Never => return Fate::Waits(Why::Limit),
        At::Limit => return Fate::Idle,
        At::Works | At::Runs => {}
    }
    match (go_on, entry.waits.filter(|why| why.stands())) {
        (GoOn::Never, _) => Fate::Idle,
        (_, Some(why)) => Fate::Waits(why),
        (GoOn::Ask, _) => Fate::Waits(Why::Setting),
        _ if twice => Fate::Waits(Why::Twice),
        _ if entry.kept && ran_unseen(entry, ended, own, till_now) => Fate::Waits(Why::Unseen),
        _ if entry.at == At::Works && over.is_some() => Fate::Unread,
        _ => Fate::GoesOn,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
    const MIN: u64 = 60_000;

    fn entry(at: At) -> Entry {
        Entry {
            pane: "pane-1".into(),
            thread: Thread::new(Agent::Claude, SID).unwrap(),
            at,
            since: 100 * MIN,
            agents: 0,
            commands: 0,
            kept: false,
            waits: None,
        }
    }

    fn crash() -> Ended {
        Ended { how: How::Crash, at: 110 * MIN }
    }

    fn fate(entry: &Entry, ended: Ended, record: Record, go_on: GoOn, twice: bool) -> Fate {
        super::fate(entry, ended, ended, record, go_on, twice, false)
    }

    fn nothing() -> Record {
        Record { said: Said::Open, at: 0 }
    }

    /// WHEN a run ends THEN the next start tells a quit, an update, the computer's own end, a crash
    /// and a power cut apart, and says when that was as near as anything shows.
    #[test]
    fn an_end_is_told_apart() {
        let of = |told, boot, alive| Ended::of(told, 100, boot, alive);
        assert_eq!(of(Some((Way::Quit, 120)), 10, 110), Ended { how: How::Quit, at: 120 });
        // Shut down later: the run had ended by itself before.
        assert_eq!(of(Some((Way::Update, 120)), 500, 110).how, How::Update);
        assert_eq!(of(Some((Way::Computer, 120)), 500, 0).how, How::Computer);
        assert_eq!(of(None, 10, 0), Ended { how: How::Crash, at: 100 });
        assert_eq!(of(None, 10, 130), Ended { how: How::Crash, at: 130 });
        assert_eq!(of(None, 500, 130), Ended { how: How::PowerCut, at: 130 });
        // A conversation written on since is no sign of life from before.
        assert_eq!(of(None, 500, 900), Ended { how: How::PowerCut, at: 500 });
        assert!(How::Crash.hard() && How::PowerCut.hard() && !How::Computer.hard());
    }

    /// WHEN a terminal ran on after the app was quit THEN only the computer ended its agent, and not
    /// before it was seen last.
    #[test]
    fn a_kept_terminal_ends_with_the_computer() {
        let quit = Ended { how: How::Quit, at: 100 };
        assert_eq!(quit.of_kept(500, 300), Ended { how: How::Computer, at: 300 });
        // Signed out, or shut down and started fast: the computer's own clock runs on.
        assert_eq!(quit.of_kept(50, 300), Ended { how: How::Computer, at: 300 });
        let crash = Ended { how: How::Crash, at: 100 };
        assert_eq!(crash.of_kept(50, 0), crash);
        assert_eq!(crash.of_kept(500, 0), Ended { how: How::Computer, at: 100 });
        let cut = Ended { how: How::PowerCut, at: 400 };
        assert_eq!(cut.of_kept(500, 450), Ended { how: How::PowerCut, at: 450 });
    }

    /// WHEN an agent was at work THEN it goes on by itself, unless it waited for the user, is at its
    /// limit, or had got done without the app seeing it.
    #[test]
    fn who_goes_on_and_who_waits() {
        let decide = |at, record| fate(&entry(at), crash(), record, GoOn::Itself, false);
        assert_eq!(decide(At::Works, nothing()), Fate::GoesOn);
        assert_eq!(decide(At::Asks, nothing()), Fate::Asked);
        assert_eq!(decide(At::Limit, nothing()), Fate::Waits(Why::Limit));
        let over = |at| Record { said: Said::Over, at };
        assert_eq!(decide(At::Works, over(101 * MIN)), Fate::Idle);
        assert_eq!(decide(At::Works, over(99 * MIN)), Fate::Unread, "the turn before this one");
        let asks = Record { said: Said::Asks, at: 105 * MIN };
        assert_eq!(decide(At::Works, asks), Fate::Asked);
    }

    /// WHEN an agent's own turn was over and its subagents or commands ran THEN it was at work, unless
    /// its terminal ran on and a turn of its ended after the app did.
    #[test]
    fn one_whose_subagents_ran_was_at_work() {
        let chat = Entry { agents: 2, ..entry(At::Runs) };
        let kept = Entry { kept: true, ..chat.clone() };
        let decide = |entry: &Entry, at| {
            let record = Record { said: Said::Over, at };
            fate(entry, crash(), record, GoOn::Itself, false)
        };
        assert_eq!(decide(&chat, 110 * MIN), Fate::GoesOn);
        assert_eq!(decide(&kept, 105 * MIN), Fate::GoesOn);
        assert_eq!(decide(&kept, 111 * MIN), Fate::Idle);
        // The user had stopped its turn, and what it had started beside that ran on.
        let stopped = Record { said: Said::Stopped, at: 99 * MIN };
        for entry in [&chat, &kept] {
            assert_eq!(fate(entry, crash(), stopped, GoOn::Itself, false), Fate::Idle);
        }
    }

    /// WHEN a terminal ran on after the app was closed and then the computer went down THEN an agent
    /// whose record nobody reads waits: it may have got done.
    #[test]
    fn one_nobody_saw_may_have_got_done() {
        let id = "ses_4f1e5a3b2d4f4a6e";
        let of = |agent| Entry {
            kept: true,
            thread: Thread::new(agent, id).unwrap(),
            ..entry(At::Works)
        };
        let quit = Ended { how: How::Quit, at: 110 * MIN };
        let own = quit.of_kept(500 * MIN, 0);
        let decide = |entry: &Entry, ended, own| {
            super::fate(entry, ended, own, nothing(), GoOn::Itself, false, false)
        };
        let open = of(Agent::OpenCode);
        assert_eq!(decide(&open, quit, own), Fate::Waits(Why::Unseen));
        assert_eq!(decide(&of(Agent::Codex), quit, own), Fate::GoesOn);
        assert_eq!(decide(&open, quit, quit), Fate::GoesOn, "it ended with the app");
        let down = Ended { how: How::PowerCut, at: 110 * MIN };
        assert_eq!(decide(&open, down, down), Fate::GoesOn);
    }

    /// WHEN the app ended hard twice within half an hour THEN nobody goes on by itself, at the starts
    /// after that one too; a question waits all the same.
    #[test]
    fn two_hard_ends_close_together_hold_everybody_back() {
        let at = |how, min: u64| Ended { how, at: min * MIN };
        assert!(!twice(at(How::Crash, 10), &[]));
        assert!(twice(at(How::PowerCut, 40), &[0, 10 * MIN]));
        assert!(!twice(at(How::Crash, 41), &[0, 10 * MIN]));
        assert!(!twice(at(How::Quit, 11), &[10 * MIN]), "the user knows of that one");
        assert!(twice(at(How::Crash, 9), &[10 * MIN]), "it ended before it wrote anything");
        let works = entry(At::Works);
        let held = Fate::Waits(Why::Twice);
        assert_eq!(fate(&works, crash(), nothing(), GoOn::Itself, true), held);
        assert_eq!(fate(&entry(At::Asks), crash(), nothing(), GoOn::Itself, true), Fate::Asked);
        let still = Entry { waits: Some(Why::Twice), ..works };
        assert_eq!(fate(&still, crash(), nothing(), GoOn::Itself, false), held);
        let asked = Entry { waits: Some(Why::Asked), ..entry(At::Asks) };
        assert_eq!(fate(&asked, crash(), nothing(), GoOn::Itself, true), Fate::Asked);
        // What only stood in its way is looked at anew.
        let folder = Entry { waits: Some(Why::Folder), ..still };
        assert_eq!(fate(&folder, crash(), nothing(), GoOn::Itself, false), Fate::GoesOn);
    }

    /// WHEN the turn it went on with broke off and the app ends THEN it goes on at the next start: that
    /// its record ends there does not make it done.
    #[test]
    fn one_that_broke_off_is_not_done() {
        let over = Record { said: Said::Over, at: 105 * MIN };
        let of =
            |waits| fate(&Entry { waits, ..entry(At::Works) }, crash(), over, GoOn::Itself, false);
        assert_eq!(of(None), Fate::Idle);
        for why in [Why::Failed, Why::Offline, Why::SignedOut] {
            assert_eq!(of(Some(why)), Fate::GoesOn);
        }
        let full = |record, go| fate(&entry(At::Limit), crash(), record, go, false);
        assert_eq!(full(over, GoOn::Itself), Fate::Waits(Why::Limit));
        assert_eq!(full(over, GoOn::Never), Fate::Idle);
        let later = Record { said: Said::Over, at: 111 * MIN };
        assert_eq!(full(later, GoOn::Itself), Fate::Idle, "its terminal ran on");
    }

    /// WHEN an agent says that it could not reach anybody THEN that is no connection, and no other
    /// error is.
    #[test]
    fn no_connection_is_told_from_other_errors() {
        for error in [
            "API Error: Unable to connect to API (ConnectionRefused)",
            "API Error: Connection error.",
            "stream disconnected before completion: error sending request for url (http://x)",
            "getaddrinfo ENOTFOUND api.example.com",
        ] {
            assert!(no_connection(error), "{error}");
        }
        for error in ["API Error: 529 Overloaded", "The turn failed", ""] {
            assert!(!no_connection(error), "{error}");
        }
        let login = "Not logged in \u{b7} Please run /login";
        assert_eq!(why_broke_off("authentication_failed", login), Some(Why::SignedOut));
        let error = "API Error: 403 Forbidden";
        assert_eq!(why_broke_off("authentication_failed", error), None);
        assert_eq!(why_broke_off("unknown", "API Error: Connection error."), Some(Why::Offline));
    }

    #[test]
    fn the_setting_asks_or_leaves_them_idle() {
        let of = |id: &str| GoOn::of(Some(&json!({ GO_ON_KEY: id })));
        assert_eq!((of("ask"), of("never"), of("else")), (GoOn::Ask, GoOn::Never, GoOn::Itself));
        assert_eq!(GoOn::of(None), GoOn::Itself);
        let decide = |at, go| fate(&entry(at), crash(), nothing(), go, false);
        assert_eq!(decide(At::Works, GoOn::Ask), Fate::Waits(Why::Setting));
        assert_eq!(decide(At::Works, GoOn::Never), Fate::Idle);
        assert_eq!(decide(At::Asks, GoOn::Never), Fate::Asked, "its question is not lost");
    }

    #[test]
    fn every_reason_has_a_name_of_its_own() {
        for (why, name, line) in Why::ALL {
            assert_eq!(Why::from_name(name), Some(why));
            assert!(!line.is_empty() && !line.ends_with('.'));
        }
    }
}
