//! What a web page asks the user, UI-free: the questions, their words, and the queue that shows
//! one at a time. Every word of a page in them is hostile: a text is cleaned and cut, a host is
//! the one the engine names, never one the page wrote.
//!
//! Each question is answered exactly once. What nobody answers is a no.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use url::Url;

use crate::agent_tools::invisible;
use crate::browser_pane::{host_within, same_host};

/// What a page may be allowed. Every other kind an engine knows is refused without a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Permission {
    Camera,
    Microphone,
    Location,
    Clipboard,
}

/// A dialog of a page's script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    /// With the text the page puts into its field.
    Prompt(String),
}

/// A question of a page. An address is the engine's, whole; what shows of it is its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The page at `from` leads to `to`, nearer to this computer than itself.
    Inward { from: String, to: String },
    /// A click in the page at `from` leads to another program.
    External { from: String, url: String },
    /// `origin` wants something, a frame of the page at `page` or that page itself.
    Permission { origin: String, page: String, kind: Permission },
    /// The server at `origin` wants a user and a password; `again`: it refused the last ones.
    Login { origin: String, realm: String, again: bool },
    /// The script of `origin` says or asks something.
    Dialog { origin: String, kind: DialogKind, text: String },
}

/// The engine's side of a question: it waits for the answer under this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AskId(pub u64);

/// The user's answer. The password never gets a `Debug` of its own.
#[derive(Clone, PartialEq, Eq)]
pub enum Answer {
    No,
    Yes,
    Login {
        user: String,
        password: String,
    },
    /// To a prompt.
    Text(String),
}

/// The longest text of a page's dialog, in characters.
const TEXT_MAX: usize = 1000;
/// The longest name of a scheme in a question.
const SCHEME_MAX: usize = 20;
/// The longest host in a question, in characters: a real one's name and port fit.
const HOST_MAX: usize = 260;

/// A piece of a question's line, so that a narrow pane cuts a host where it may be cut: at its
/// beginning, never where it says whose site it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Words(String),
    Host(String),
}

impl Piece {
    pub fn text(&self) -> &str {
        match self {
            Piece::Words(text) | Piece::Host(text) => text,
        }
    }
}

impl Ask {
    /// The one line of its strip, or the title of its card.
    pub fn line(&self) -> String {
        self.pieces(None).iter().map(Piece::text).collect()
    }

    /// [`Self::line`] in pieces. Who asks from `served`, where the app serves the page's own file,
    /// is "The page": that address says nothing to the user.
    pub fn pieces(&self, served: Option<&str>) -> Vec<Piece> {
        let words = |text: &str| Piece::Words(text.to_owned());
        let host = |url: &str| Piece::Host(host_within(url, HOST_MAX));
        let ours = |url: &str| served.is_some_and(|served| same_host(url, served));
        let who = |url: &str| if ours(url) { words("The page") } else { host(url) };
        match self {
            Ask::Inward { from, to } => vec![who(from), words(" wants to open "), host(to)],
            Ask::External { from, url } => {
                let scheme = url.split(':').next().unwrap_or_default();
                let scheme: String = scheme.chars().take(SCHEME_MAX).collect();
                vec![who(from), Piece::Words(format!(" wants to open an app ({scheme})"))]
            }
            Ask::Permission { origin, page, kind } => {
                let what = match kind {
                    Permission::Camera => "to use your camera",
                    Permission::Microphone => "to use your microphone",
                    Permission::Location => "to know your location",
                    Permission::Clipboard => "to read your clipboard",
                };
                let what = Piece::Words(format!(" wants {what}"));
                match same_host(origin, page) {
                    true => vec![who(origin), what],
                    false if ours(page) => vec![host(origin), words(" in the page"), what],
                    false => vec![host(origin), words(" in "), host(page), what],
                }
            }
            Ask::Login { origin, .. } => vec![words("Sign in to "), host(origin)],
            Ask::Dialog { origin, .. } => vec![who(origin), words(" says")],
        }
    }

    /// Its yes and its no.
    pub fn choices(&self) -> (&'static str, &'static str) {
        match self {
            Ask::Inward { .. } => ("Open", "Block"),
            Ask::External { .. } => ("Open", "Cancel"),
            Ask::Permission { .. } => ("Allow", "Block"),
            Ask::Login { .. } => ("Sign in", "Cancel"),
            Ask::Dialog { .. } => ("OK", "Cancel"),
        }
    }

    /// Whether it is a card in the page's place, with the page's keys, and no strip under the bar.
    pub fn is_card(&self) -> bool {
        matches!(self, Ask::Login { .. } | Ask::Dialog { .. })
    }
}

/// A text of a page as a dialog shows it: without what does not show, cut at [`TEXT_MAX`].
pub fn clean_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    let shows = |c: &char| *c == '\n' || *c == '\t' || !(c.is_control() || invisible(*c));
    let mut left = text.chars().filter(shows);
    let mut clean: String = left.by_ref().take(TEXT_MAX).collect();
    if left.next().is_some() {
        clean.push('\u{2026}');
    }
    clean.trim_end().to_owned()
}

/// A server's name for what a log-in is for: [`clean_text`], on one line.
pub fn clean_line(text: &str) -> String {
    let clean = clean_text(text);
    let line: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(80) {
        Some((at, _)) => format!("{}\u{2026}", &line[..at]),
        None => line,
    }
}

/// The origin of `url`, `https://example.com`: who asks. Empty for none.
pub fn origin_of(url: &str) -> String {
    let origin = Url::parse(url).ok().map(|u| u.origin()).filter(|o| o.is_tuple());
    origin.map(|o| o.ascii_serialization()).unwrap_or_default()
}

/// The realm in a server's `Basic realm="…"`, as a log-in shows it.
pub fn realm_of(challenge: &str) -> String {
    let lower = challenge.to_ascii_lowercase();
    let Some(at) = lower.find("realm=") else { return String::new() };
    let rest = &challenge[at + "realm=".len()..];
    let quoted = rest.strip_prefix('"').map(|q| q.split('"').next().unwrap_or_default());
    clean_line(quoted.unwrap_or(rest.split(',').next().unwrap_or_default()))
}

/// How many may wait behind the one that shows.
const WAITING_MAX: usize = 3;
/// How long one waits for its answer.
pub const ASK_FOR: Duration = Duration::from_secs(120);

struct Waiting {
    ask: Ask,
    /// Every question that gets this answer: equal ones share it.
    ids: Vec<AskId>,
    since: Instant,
}

/// The questions of one page, the first of which shows. What it hands out has to be answered.
#[derive(Default)]
pub struct AskQueue {
    waiting: VecDeque<Waiting>,
}

impl AskQueue {
    /// Takes `ask` in. Too many wait: it comes back, for a no.
    #[must_use]
    pub fn push(&mut self, id: AskId, ask: Ask, now: Instant) -> Option<AskId> {
        if let Some(same) = self.waiting.iter_mut().find(|w| w.ask == ask) {
            same.ids.push(id);
            return None;
        }
        if self.waiting.len() > WAITING_MAX {
            return Some(id);
        }
        self.waiting.push_back(Waiting { ask, ids: vec![id], since: now });
        None
    }

    /// The question that shows.
    pub fn front(&self) -> Option<&Ask> {
        self.waiting.front().map(|w| &w.ask)
    }

    /// The number of the question that shows: another one means another question.
    pub fn front_id(&self) -> Option<AskId> {
        self.waiting.front()?.ids.first().copied()
    }

    /// The user answered the one that shows: whom to tell.
    #[must_use]
    pub fn answered(&mut self) -> Vec<AskId> {
        self.waiting.pop_front().map(|w| w.ids).unwrap_or_default()
    }

    /// Those that waited too long, for a no.
    #[must_use]
    pub fn expired(&mut self, now: Instant) -> Vec<AskId> {
        self.take(|w| now.saturating_duration_since(w.since) >= ASK_FOR)
    }

    /// Those of the `kind` the user has just said no to, for the same no.
    #[must_use]
    pub fn refused(&mut self, kind: impl Fn(&Ask) -> bool) -> Vec<AskId> {
        self.take(|w| kind(&w.ask))
    }

    /// All of them, for a no: the page goes, or its pane.
    #[must_use]
    pub fn drain(&mut self) -> Vec<AskId> {
        self.take(|_| true)
    }

    fn take(&mut self, goes: impl Fn(&Waiting) -> bool) -> Vec<AskId> {
        let (gone, left) = self.waiting.drain(..).partition::<Vec<_>, _>(goes);
        self.waiting = left.into();
        gone.into_iter().flat_map(|w| w.ids).collect()
    }
}

/// Dialogs that come right after the last answer are one run: the user has no way to the page
/// between them.
const AT_ONCE: Duration = Duration::from_secs(1);
/// How many of a run show.
const RUN_MAX: u32 = 3;

/// Keeps a page's dialogs from holding the pane: after [`RUN_MAX`] in a row none shows until the
/// next page.
#[derive(Default)]
pub struct DialogRun {
    count: u32,
    answered: Option<Instant>,
}

impl DialogRun {
    /// Whether the dialog that came `now` shows.
    pub fn shows(&mut self, now: Instant) -> bool {
        let follows = self.answered.is_some_and(|at| now.saturating_duration_since(at) < AT_ONCE);
        if self.count <= RUN_MAX {
            self.count = if follows { self.count + 1 } else { 1 };
        }
        self.count <= RUN_MAX
    }

    pub fn answered(&mut self, now: Instant) {
        self.answered = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(host: &str) -> Ask {
        let origin = format!("https://{host}");
        Ask::Permission { page: origin.clone(), origin, kind: Permission::Camera }
    }

    #[test]
    fn a_question_is_answered_once_and_equal_ones_together() {
        let (mut queue, now) = (AskQueue::default(), Instant::now());
        let ids: Vec<AskId> = (0..9).map(AskId).collect();
        assert_eq!(queue.push(ids[0], camera("a.example"), now), None);
        assert_eq!(queue.push(ids[1], camera("a.example"), now), None);
        assert_eq!(queue.push(ids[2], camera("b.example"), now), None);
        assert_eq!(queue.front(), Some(&camera("a.example")));
        assert_eq!(queue.answered(), [ids[0], ids[1]]);
        assert_eq!(queue.front_id(), Some(ids[2]));
        assert_eq!(queue.answered(), [ids[2]]);
        assert!(queue.answered().is_empty() && queue.front().is_none());
    }

    #[test]
    fn three_wait_behind_the_first_and_the_next_is_refused() {
        let (mut queue, now) = (AskQueue::default(), Instant::now());
        for n in 0..4 {
            assert_eq!(queue.push(AskId(n), camera(&format!("{n}.example")), now), None);
        }
        assert_eq!(queue.push(AskId(4), camera("4.example"), now), Some(AskId(4)));
        assert_eq!(queue.push(AskId(5), camera("3.example"), now), None, "shares an answer");
        assert_eq!(queue.drain(), [0, 1, 2, 3, 5].map(AskId));
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn what_nobody_answers_ends() {
        let (mut queue, now) = (AskQueue::default(), Instant::now());
        let _ = queue.push(AskId(1), camera("a.example"), now);
        let _ = queue.push(AskId(2), camera("b.example"), now + Duration::from_secs(60));
        assert!(queue.expired(now + Duration::from_secs(119)).is_empty());
        assert_eq!(queue.expired(now + ASK_FOR), [AskId(1)]);
        assert_eq!(queue.front(), Some(&camera("b.example")));
    }

    #[test]
    fn one_no_is_for_all_of_its_kind() {
        let (mut queue, now) = (AskQueue::default(), Instant::now());
        let to = |n: u64| format!("http://localhost:3000/{n}");
        for n in 1..4 {
            let ask = Ask::Inward { from: "https://evil.example/".into(), to: to(n) };
            assert_eq!(queue.push(AskId(n), ask, now), None);
        }
        assert_eq!(queue.push(AskId(4), camera("a.example"), now), None);
        assert_eq!(queue.answered(), [AskId(1)]);
        assert_eq!(queue.refused(|ask| matches!(ask, Ask::Inward { .. })), [2, 3].map(AskId));
        assert_eq!(queue.front(), Some(&camera("a.example")));
    }

    #[test]
    fn a_question_says_who_asks_and_shows_no_trick() {
        let page = "https://shop.example/x".to_owned();
        let asks = |ask: Ask| ask.line();
        assert_eq!(asks(camera("shop.example")), "shop.example wants to use your camera");
        let origin = "https://ads.example".to_owned();
        let kind = Permission::Location;
        assert_eq!(
            asks(Ask::Permission { origin, page: page.clone(), kind }),
            "ads.example in shop.example wants to know your location"
        );
        let to = "http://localhost:3000/a?token=1".to_owned();
        let inward = asks(Ask::Inward { from: page.clone(), to });
        assert_eq!(inward, "shop.example wants to open localhost:3000");
        let url = "mailto:a@b.example?body=x".to_owned();
        let external = asks(Ask::External { from: page, url });
        assert_eq!(external, "shop.example wants to open an app (mailto)");
        assert_eq!(clean_text("a\u{202e}b\u{200b}\r\nc\u{7}  "), "ab\nc");
        assert_eq!(clean_text(&"x".repeat(2000)).chars().count(), TEXT_MAX + 1);
        assert_eq!(clean_line(" Staging \n area\u{202e} "), "Staging area");
        assert_eq!(realm_of("Basic realm=\"Staging, x\", charset=\"UTF-8\""), "Staging, x");
        assert_eq!(realm_of("basic Realm=plain, charset=x"), "plain");
        assert_eq!(realm_of("Basic"), "");
        assert_eq!(origin_of("https://a.example:8443/x?y"), "https://a.example:8443");
        assert_eq!(origin_of("about:blank"), "");
    }

    /// WHEN a page the app itself serves asks THEN it is "The page", and any other is still named.
    #[test]
    fn a_page_of_the_apps_own_is_not_named_by_its_address() {
        let at = "http://127.0.0.1:16577".to_owned();
        let asks = |ask: Ask| {
            let pieces = ask.pieces(Some("http://127.0.0.1:16577/0f/"));
            pieces.iter().map(Piece::text).collect::<String>()
        };
        let says = |origin: &str| {
            asks(Ask::Dialog { origin: origin.into(), kind: DialogKind::Alert, text: "x".into() })
        };
        assert_eq!(says(&at), "The page says");
        assert_eq!(says("http://127.0.0.1:3000"), "127.0.0.1:3000 says");
        let may = |origin: &str| {
            let kind = Permission::Camera;
            asks(Ask::Permission { origin: origin.into(), page: at.clone(), kind })
        };
        assert_eq!(may(&at), "The page wants to use your camera");
        assert_eq!(may("https://ads.example"), "ads.example in the page wants to use your camera");
        let to = "http://localhost:3000/".to_owned();
        let inward = asks(Ask::Inward { from: at.clone(), to });
        assert_eq!(inward, "The page wants to open localhost:3000");
        let to = "https://shop.example/".to_owned();
        let away = asks(Ask::Inward { from: to, to: at.clone() });
        assert_eq!(away, "shop.example wants to open 127.0.0.1:16577", "where it leads is said");
    }

    #[test]
    fn a_page_cannot_hold_the_pane_with_dialogs() {
        let (mut run, mut now) = (DialogRun::default(), Instant::now());
        for _ in 0..3 {
            assert!(run.shows(now));
            run.answered(now);
            now += Duration::from_millis(5);
        }
        assert!(!run.shows(now));
        assert!(!run.shows(now + Duration::from_secs(60)), "until the next page");
        // One now and then is no run.
        let mut run = DialogRun::default();
        for _ in 0..9 {
            assert!(run.shows(now));
            run.answered(now);
            now += Duration::from_secs(5);
        }
    }
}
