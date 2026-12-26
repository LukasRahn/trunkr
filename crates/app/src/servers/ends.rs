//! The terminals on servers that are to end, because the user closed their panes. The server may be
//! out of reach then, or its one line busy for minutes. What is not done yet stays on this list, over
//! a quit too, until the server is connected again; a pane that starts on such a terminal takes it
//! off.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::ssh_tmux::kept_names;

/// The argument of `tmux ls -F` whose lines [`to_end`] reads.
pub const FORMAT: &str = "#{session_name} #{session_last_attached}";

struct End {
    profile: String,
    /// Where that profile led then ([`super::login_of`]).
    server: String,
    session: String,
    /// When its pane was closed, in Unix seconds.
    closed: u64,
    /// It is not to end any more: whatever is on its way to end it must not.
    off: Arc<AtomicBool>,
}

impl End {
    fn read(entry: &Value) -> Option<End> {
        let text = |key: &str| entry.get(key)?.as_str().map(str::to_owned);
        Some(End {
            profile: text("profile")?,
            server: text("server")?,
            session: text("session")?,
            closed: entry.get("closed")?.as_u64()?,
            off: Arc::default(),
        })
    }
}

/// The list, and its file.
pub struct Ends {
    all: Vec<End>,
    file: Option<PathBuf>,
    /// What the file holds.
    written: Vec<Value>,
}

impl Ends {
    pub fn open(file: Option<PathBuf>) -> Ends {
        let text = file.as_ref().and_then(|file| std::fs::read(file).ok());
        let written: Vec<Value> =
            text.and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        Ends { all: written.iter().filter_map(End::read).collect(), file, written }
    }

    fn find(&mut self, profile: &str, session: &str) -> Option<&mut End> {
        self.all.iter_mut().find(|end| end.profile == profile && end.session == session)
    }

    /// `session` on `server` is to end. The flag says that it is not any more.
    pub fn add(&mut self, profile: &str, server: &str, session: &str) -> Arc<AtomicBool> {
        let closed = epoch_now_ms() / 1000;
        if let Some(end) = self.find(profile, session) {
            (end.server, end.closed) = (server.to_owned(), closed);
            return end.off.clone();
        }
        let off = Arc::<AtomicBool>::default();
        self.all.push(End {
            profile: profile.to_owned(),
            server: server.to_owned(),
            session: session.to_owned(),
            closed,
            off: off.clone(),
        });
        off
    }

    /// `session` ended, or it is not to end any more.
    pub fn take_off(&mut self, profile: &str, session: &str) {
        if let Some(end) = self.find(profile, session) {
            end.off.store(true, Ordering::SeqCst);
        }
        self.all.retain(|end| !end.off.load(Ordering::SeqCst));
    }

    /// What is to end on `server`, and since when.
    pub fn on(&self, profile: &str, server: &str) -> Vec<(String, u64)> {
        let there = self.all.iter().filter(|end| end.profile == profile && end.server == server);
        there.map(|end| (end.session.clone(), end.closed)).collect()
    }

    /// Forgets those of profiles that are no more: nothing leads there from here.
    pub fn keep(&mut self, is_profile: impl Fn(&str) -> bool) {
        self.all.retain(|end| is_profile(&end.profile));
    }

    /// Writes the list, where it is another than the file's.
    pub fn save(&mut self) {
        let entry = |end: &End| {
            json!({"profile": end.profile, "server": end.server, "session": end.session,
                "closed": end.closed})
        };
        let now: Vec<Value> = self.all.iter().map(entry).collect();
        if now == self.written {
            return;
        }
        if let Some(file) = &self.file
            && let Err(e) = write_atomic(file, json!(now).to_string().as_bytes())
        {
            log::warn!("{}: {e}", file.display());
        }
        self.written = now;
    }
}

/// Whether `session`, closed here at `closed`, is one of those tmux lists ([`FORMAT`]) and nobody came
/// back to it since: another device has it too, and its pane there may have been opened later.
pub fn to_end(list: &str, session: &str, closed: u64) -> bool {
    let names = kept_names(session);
    let mut ours = list.lines().filter_map(|line| {
        let (name, attached) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        names.iter().any(|ours| ours == name).then(|| attached.parse().unwrap_or(0))
    });
    ours.next().is_some_and(|attached: u64| attached <= closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_to_end_is_known_after_a_quit_until_a_pane_takes_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("ends.json");
        let open = || Ends::open(Some(file.clone()));
        let on = |ends: &Ends, profile: &str, server: &str| -> Vec<String> {
            ends.on(profile, server).into_iter().map(|(session, _)| session).collect()
        };
        let mut ends = open();
        let off = ends.add("p1", "me@box", "abcd1234");
        for (profile, server, session) in [
            ("p1", "me@box", "abcd1234"),
            ("p1", "me@old", "abcd5678"),
            ("p2", "me@box", "abcd1234"),
        ] {
            ends.add(profile, server, session);
        }
        ends.save();
        assert_eq!(on(&open(), "p1", "me@box"), ["abcd1234"]);
        assert_eq!(on(&open(), "p1", "me@old"), ["abcd5678"], "the profile leads elsewhere now");
        ends.take_off("p1", "abcd1234");
        assert!(off.load(Ordering::SeqCst), "one on its way is stopped");
        ends.keep(|id| id == "p1");
        ends.save();
        let left = open();
        assert_eq!(on(&left, "p1", "me@old"), ["abcd5678"]);
        assert!(on(&left, "p1", "me@box").is_empty() && on(&left, "p2", "me@box").is_empty());
        std::fs::write(&file, "[{\"profile\":\"p1\"").unwrap();
        assert!(on(&open(), "p1", "me@old").is_empty(), "a broken file ends nothing");
    }

    #[test]
    fn a_terminal_somebody_came_back_to_goes_on() {
        let names = kept_names("abcd1234");
        let list = |name: &str, at: &str| format!("other 5\n{name} {at}\n");
        assert!(to_end(&list(&names[0], "100"), "abcd1234", 100));
        assert!(to_end(&list(&names[1], "99"), "abcd1234", 100));
        assert!(!to_end(&list(&names[0], "101"), "abcd1234", 100), "opened elsewhere since");
        assert!(to_end(&list(&names[0], ""), "abcd1234", 100), "an old tmux does not say when");
        assert!(!to_end("other 5\n", "abcd1234", 100) && !to_end("", "abcd1234", 100));
        assert!(!to_end(&list("x; ls", "1"), "x; ls", 100), "no name of ours");
    }
}
