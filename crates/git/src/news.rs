//! Looking for news from the remote by itself, without a word: when, and the fetch that asks nobody
//! for anything.
//!
//! [`Pace`] has no clock: whoever holds it tells it the time.

use std::time::Duration;

use crate::remote::{OVER_OWN, why};
use crate::run::{Call, LOCAL, NET, Opts, Watch};
use crate::service::{Disk, Git, RepoAt, not_run};

/// When the remote is asked, in milliseconds of the caller's clock.
#[derive(Clone, Debug, Default)]
pub struct Pace {
    /// `None`: as soon as somebody looks.
    next: Option<u64>,
    running: bool,
    /// How many times in a row there was no answer.
    misses: u32,
}

const MINUTE: u64 = 60_000;

impl Pace {
    /// How often while somebody looks.
    const EVERY: u64 = 5 * MINUTE;
    /// What was heard this long ago is still news when the panel comes into view.
    const FRESH: u64 = MINUTE;
    /// The longest pause after no answer, which doubles each time.
    const LONGEST: u64 = 80 * MINUTE;

    /// Somebody looks, and it was `ago` that the remote last said something. `None`: nobody knows.
    pub fn show(&mut self, now: u64, ago: Option<Duration>) {
        if self.misses > 0 {
            return;
        }
        let ago = ago.map(|ago| u64::try_from(ago.as_millis()).unwrap_or(u64::MAX));
        self.next = Some(match ago {
            Some(ago) if ago < Self::FRESH => now + Self::EVERY - ago,
            _ => now,
        });
    }

    /// Whether to ask now; true means that it is asked from here on, until [`Self::done`].
    pub fn due(&mut self, now: u64) -> bool {
        let due = !self.running && self.next.is_none_or(|next| now >= next);
        self.running |= due;
        due
    }

    /// The question is over. `heard`: the remote answered.
    pub fn done(&mut self, now: u64, heard: bool) {
        self.running = false;
        self.misses = if heard { 0 } else { (self.misses + 1).min(8) };
        let pause = Self::EVERY << self.misses;
        self.next = Some(now + pause.min(Self::LONGEST));
    }

    /// The question was called off here: it says nothing about the remote, and is asked again.
    pub fn called_off(&mut self) {
        self.running = false;
    }

    /// The user's own fetch, pull or push reached it.
    pub fn heard(&mut self, now: u64) {
        (self.misses, self.next) = (0, Some(now + Self::EVERY));
    }
}

/// No question in a terminal, no window of a credential helper, no program that asks for a password,
/// and an ssh that fails where it would ask.
const SILENT: Opts = Opts {
    timeout: Duration::from_secs(60),
    env: &[
        ("GIT_TERMINAL_PROMPT", "0"),
        // Set and empty: git looks for no other one.
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS_REQUIRE", "never"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=20"),
    ],
    ..NET
};

/// No tidying up behind it, which could take minutes. Nor a word in `FETCH_HEAD`: an agent may be
/// about to merge what it fetched itself.
const FETCH: [&str; 15] = [
    "-c",
    "credential.interactive=false",
    "-c",
    "core.askPass=",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "fetch",
    "--prune",
    // Tags are the user's own too.
    "--no-prune-tags",
    "--quiet",
    "--no-write-fetch-head",
    "--no-recurse-submodules",
    "--",
];

impl Git {
    /// Asks `remote` what is new, or says why not. Only a trusted repository on this disk, never
    /// through an ssh the user set up, as nobody knows what that one asks, and not where the settings
    /// have a fetch write more than what is known of the remote ([`Git::reach`]): nobody asked for that.
    pub fn fetch_quietly(&self, at: &RepoAt, remote: &str, watch: &Watch) -> Result<(), String> {
        self.gate(&at.root)?;
        if at.disk != Disk::Here {
            return Err("Not on a server".into());
        }
        if self.has_own_ssh(&[], &at.root) {
            let args = ["ls-remote", "--get-url", "--", remote];
            let out = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
            let web = ["https://", "http://"].iter().any(|start| out.stdout.starts_with(start));
            if !web {
                return Err("An ssh of the user's own".into());
            }
        }
        if self.reach(&at.root)?.outside.contains_key(remote) {
            return Err(OVER_OWN.into());
        }
        let args = [&FETCH[..], &[remote]].concat();
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SILENT) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code == 0 { Ok(()) } else { Err(why(&out.stderr, "git fetch failed")) }
    }
}

/// Whether the connection costs by what goes over it, or is used up: a phone's, a plane's. Windows
/// says so; elsewhere nobody is asked and it counts as a plain one.
#[cfg(windows)]
pub fn is_metered() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleA, GetProcAddress, LoadLibraryA,
    };
    /// `NL_NETWORK_CONNECTIVITY_HINT`.
    #[repr(C)]
    #[derive(Default)]
    struct Hint {
        level: i32,
        cost: i32,
        near_limit: u8,
        over_limit: u8,
        roaming: u8,
    }
    type Ask = unsafe extern "system" fn(*mut Hint) -> u32;
    const FIXED: i32 = 2;
    const VARIABLE: i32 = 3;
    let mut hint = Hint::default();
    // Not in a Windows 10 of before 2004: looked up, or the app would not start there.
    // SAFETY: a system library by its name, and its function with the signature it is documented
    // with, which writes the struct handed to it.
    let answered = unsafe {
        let name = c"iphlpapi.dll".as_ptr().cast();
        let there = GetModuleHandleA(name);
        let library = if there.is_null() { LoadLibraryA(name) } else { there };
        if library.is_null() {
            return false;
        }
        let Some(ask) = GetProcAddress(library, c"GetNetworkConnectivityHint".as_ptr().cast())
        else {
            return false;
        };
        std::mem::transmute::<unsafe extern "system" fn() -> isize, Ask>(ask)(&mut hint)
    };
    answered == 0 && (matches!(hint.cost, FIXED | VARIABLE) || hint.over_limit + hint.roaming > 0)
}

#[cfg(not(windows))]
pub fn is_metered() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_when_it_comes_into_view_and_every_five_minutes() {
        let mut pace = Pace::default();
        pace.show(0, None);
        assert!(pace.due(0) && !pace.due(1), "asked once");
        pace.done(1_000, true);
        assert!(!pace.due(4 * MINUTE) && pace.due(1_000 + 5 * MINUTE));
        pace.done(5 * MINUTE + 2_000, true);
        // Looked away and back: what it heard just now is still news, but not after a while.
        pace.show(5 * MINUTE + 32_000, Some(Duration::from_secs(30)));
        assert!(!pace.due(5 * MINUTE + 33_000));
        pace.show(8 * MINUTE, Some(Duration::from_secs(170)));
        assert!(pace.due(8 * MINUTE));
    }

    #[test]
    fn without_an_answer_it_waits_longer_each_time() {
        let mut pace = Pace::default();
        let (mut now, mut pauses) = (0, Vec::new());
        for _ in 0..6 {
            assert!(pace.due(now));
            pace.done(now, false);
            // Coming back to it does not make it ask again.
            pace.show(now + 1, None);
            let before = now;
            while !pace.clone().due(now) {
                now += MINUTE;
            }
            pauses.push((now - before) / MINUTE);
        }
        assert_eq!(pauses, [10, 20, 40, 80, 80, 80]);
        // The user reached it.
        pace.heard(now);
        assert!(!pace.due(now + 4 * MINUTE) && pace.due(now + 5 * MINUTE));
        // Called off for a press of the user's: no miss, and it is due as before.
        pace.called_off();
        assert!(pace.due(now + 5 * MINUTE + 1));
        pace.done(now + 5 * MINUTE + 2, false);
        assert!(pace.due(now + 16 * MINUTE), "the first miss in a row");
    }
}
