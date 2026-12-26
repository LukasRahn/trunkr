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

/// The argument of `tmux ls -F` whose lines [`left`] reads.
pub const FORMAT: &str = "#{session_name} #{session_last_attached}";
/// What two clocks may differ by, in seconds, besides what is known of it.
const SLACK: i64 = 5;

struct End {
    profile: String,
    /// Where that profile led then ([`super::login_of`]).
    server: String,
    session: String,
    /// What its pane was called.
    title: String,
    /// When that was closed, in Unix seconds of this device.
    closed: i64,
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
            title: text("title").unwrap_or_default(),
            closed: entry.get("closed")?.as_i64()?,
            off: Arc::default(),
        })
    }
}

/// One that is to end, as [`Ends::on`] tells of it.
pub struct ToEnd {
    pub session: String,
    pub title: String,
    pub closed: i64,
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

    /// `session` on `server`, whose pane was called `title`, is to end. The flag says that it is not
    /// any more.
    pub fn add(
        &mut self,
        profile: &str,
        server: &str,
        session: &str,
        title: &str,
    ) -> Arc<AtomicBool> {
        let closed = i64::try_from(epoch_now_ms() / 1000).unwrap_or(i64::MAX);
        if let Some(end) = self.find(profile, session) {
            (end.server, end.title, end.closed) = (server.to_owned(), title.to_owned(), closed);
            return end.off.clone();
        }
        let off = Arc::<AtomicBool>::default();
        self.all.push(End {
            profile: profile.to_owned(),
            server: server.to_owned(),
            session: session.to_owned(),
            title: title.to_owned(),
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

    /// What is to end on `server`.
    pub fn on(&self, profile: &str, server: &str) -> Vec<ToEnd> {
        let there = self.all.iter().filter(|end| end.profile == profile && end.server == server);
        let of = |end: &End| ToEnd {
            session: end.session.clone(),
            title: end.title.clone(),
            closed: end.closed,
        };
        there.map(of).collect()
    }

    /// Forgets those of profiles that are no more: nothing leads there from here.
    pub fn keep(&mut self, is_profile: impl Fn(&str) -> bool) {
        self.all.retain(|end| is_profile(&end.profile));
    }

    /// Writes the list, where it is another than the file's.
    pub fn save(&mut self) {
        let entry = |end: &End| {
            json!({"profile": end.profile, "server": end.server, "session": end.session,
                "title": end.title, "closed": end.closed})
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

/// What became of a terminal that is to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Gone,
    /// It runs, and nobody came back to it.
    Untouched,
    /// Somebody came back to it since: another device has it too, and its pane there was opened
    /// later.
    Used,
}

/// What became of `session`, closed here at `closed`, by what tmux lists ([`FORMAT`]) on a server
/// whose clock is `ahead` seconds ahead.
pub fn left(list: &str, session: &str, closed: i64, ahead: i64) -> Left {
    let names = kept_names(session);
    let mut ours = list.lines().filter_map(|line| {
        let (name, attached) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        names.iter().any(|ours| ours == name).then(|| attached.parse::<i64>().unwrap_or(0))
    });
    let until = closed.saturating_add(ahead).saturating_add(SLACK);
    match ours.next() {
        None => Left::Gone,
        Some(attached) if attached <= until => Left::Untouched,
        Some(_) => Left::Used,
    }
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
            ends.on(profile, server).into_iter().map(|end| end.session).collect()
        };
        let mut ends = open();
        let off = ends.add("p1", "me@box", "abcd1234", "fix login");
        for (profile, server, session) in [
            ("p1", "me@box", "abcd1234"),
            ("p1", "me@old", "abcd5678"),
            ("p2", "me@box", "abcd1234"),
        ] {
            ends.add(profile, server, session, "fix login");
        }
        ends.save();
        assert_eq!(on(&open(), "p1", "me@box"), ["abcd1234"]);
        assert_eq!(open().on("p1", "me@box")[0].title, "fix login");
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
        let of = |name: &str, at: &str| left(&list(name, at), "abcd1234", 1000, 0);
        assert_eq!(of(&names[0], "1000"), Left::Untouched);
        assert_eq!(of(&names[1], "99"), Left::Untouched);
        assert_eq!(of(&names[0], "1060"), Left::Used, "opened elsewhere since");
        assert_eq!(of(&names[0], ""), Left::Untouched, "an old tmux does not say when");
        assert_eq!(left("other 5\n", "abcd1234", 1000, 0), Left::Gone);
        assert_eq!(left("", "abcd1234", 1000, 0), Left::Gone);
        assert_eq!(left(&list("x; ls", "1"), "x; ls", 1000, 0), Left::Gone, "no name of ours");
    }

    /// The server's clock was some minutes ahead: a terminal whose pane had just connected ran on for
    /// good. With one that is behind, one opened again elsewhere was ended at work.
    #[test]
    fn a_server_with_another_time_is_no_reason() {
        let name = &kept_names("abcd1234")[0];
        for ahead in [600, -600] {
            let of = |at: i64| left(&format!("{name} {}\n", at + ahead), "abcd1234", 1000, ahead);
            assert_eq!(of(990), Left::Untouched, "{ahead}");
            assert_eq!(of(1060), Left::Used, "{ahead}");
        }
    }
}
