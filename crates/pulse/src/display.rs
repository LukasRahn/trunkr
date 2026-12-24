//! What the window tells of a pane's status beside its state ([`crate::state`]), UI-free: how long
//! it has held, whether a pane is an agent's, and the notices a status gives.

use crate::state::AgentState;
use crate::wait::{WaitKind, wait_kind_of, waited_label};
use crate::{PulseInfo, Status};

/// How long a state has held (#753), as a row says it beside the state: `<1m`, `4m`, `2h`, `3d`.
pub fn age(ms: u64) -> String {
    const MIN: u64 = 60_000;
    match ms / MIN {
        0 => "<1m".into(),
        m if m < 60 => format!("{m}m"),
        m if m < 48 * 60 => format!("{}h", m / 60),
        m => format!("{}d", m / (24 * 60)),
    }
}

/// Whether a pane counts as an agent: its first status makes it one, a shell's exit ends that. A
/// program's OSC 7501 `error` (#759) does not: its shell still runs.
pub fn is_agent(info: Option<&PulseInfo>) -> bool {
    info.is_some_and(|i| i.status != Status::Exited || i.agent == crate::Agent::Program)
}

/// Which come-back state a notice is about: with the pane, what makes two notices the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Input,
    Approval,
    Done,
    /// A message of the app's own, about no pane (#394): a failure or a refusal.
    Message,
    /// One with good news.
    News,
}

impl NoticeKind {
    /// The app's own message, about no pane ([`NoticeStack::message`]).
    pub fn is_message(self) -> bool {
        matches!(self, NoticeKind::Message | NoticeKind::News)
    }
}

/// What a notification says under the pane's name, and the colour of its dot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub body: String,
    pub color: u32,
}

/// A pane's new status against what it announced last (`last`, kept per pane): the notice for a
/// transition into a come-back state (waiting, needs approval, done), else `None`. The same state
/// reported again is no transition; any other status re-arms, so the next one is announced.
/// Whether and where the notice shows is [`crate::notify_channel`]'s call.
pub fn next_notice(info: Option<&PulseInfo>, last: &mut Option<&'static str>) -> Option<Notice> {
    let Some(info) = info.filter(|i| matches!(i.status, Status::Waiting | Status::Done)) else {
        *last = None;
        return None;
    };
    let waiting = info.status == Status::Waiting;
    let sig = match (waiting, info.needs_approval) {
        (true, false) => "waiting",
        (true, true) => "waiting+approval",
        (false, false) => "done",
        (false, true) => "done+approval",
    };
    if *last == Some(sig) {
        return None;
    }
    *last = Some(sig);
    if let Some(kind) = wait_kind_of(Some(info)) {
        return Some(wait_notice(kind, kind.text().to_owned()));
    }
    let body = info.dur.as_deref().map_or("Done".to_owned(), |d| format!("Done ({d})"));
    Some(Notice { kind: NoticeKind::Done, body, color: AgentState::Done.color() })
}

/// The least time between two notices about one pane: a status is a line the pane's output
/// carries, which any program in it can print, alternating as fast as it likes (#510).
pub const NOTICE_GAP_MS: u64 = 1000;

/// Whether a notice of `kind` about a pane whose last one went out as `last` (when, on the
/// caller's clock, and its kind) may go out at `now`; if so, it is the last from here on. Inside
/// the gap only a question after a Done still goes: the user must answer that one, and a dropped
/// notice never comes back.
pub fn notice_due(last: &mut Option<(u64, NoticeKind)>, kind: NoticeKind, now: u64) -> bool {
    let asks = kind != NoticeKind::Done;
    let held = last.is_some_and(|(at, was)| {
        let question_after_done = asks && was == NoticeKind::Done;
        now.saturating_sub(at) < NOTICE_GAP_MS && !question_after_done
    });
    if held {
        return false;
    }
    *last = Some((now, kind));
    true
}

/// The second word about a pane blocked for too long ([`crate::wait::due_escalations`]): how long
/// it has waited.
pub fn escalation_notice(kind: WaitKind, waited_ms: i64) -> Notice {
    wait_notice(kind, format!("Still needs you, {}", waited_label(waited_ms)))
}

fn wait_notice(kind: WaitKind, body: String) -> Notice {
    let kind = match kind {
        WaitKind::Approval => NoticeKind::Approval,
        WaitKind::Input => NoticeKind::Input,
    };
    Notice { kind, body, color: AgentState::NeedsYou.color() }
}

fn message_key(title: &str, body: &str) -> String {
    format!("message:{title}:{body}")
}

/// How many in-app cards show at once; the rest wait behind a `+N` line.
pub const MAX_VISIBLE_NOTICES: usize = 3;
/// How long a card stays.
pub const NOTICE_MS: u64 = 6000;

/// One in-app card: the pane it points at (its leaf id), its name and the notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub pane: String,
    pub title: String,
    pub notice: Notice,
    /// When it goes, in ms on the caller's clock.
    pub until: u64,
}

/// The in-app cards (where Settings puts them, #688), oldest first. A repeat of the same pane and
/// kind replaces its card (and moves it to the newest place); only the newest
/// [`MAX_VISIBLE_NOTICES`] show, the older ones still counting down their own time. The app's own
/// messages ([`NoticeStack::message`]) pile up among them and stay until closed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoticeStack {
    cards: Vec<Card>,
}

impl NoticeStack {
    pub fn show(&mut self, pane: &str, title: &str, notice: Notice, now: u64) {
        let kind = notice.kind;
        self.cards.retain(|c| !(c.pane == pane && c.notice.kind == kind));
        let until = now + NOTICE_MS;
        self.cards.push(Card { pane: pane.into(), title: title.into(), notice, until });
    }

    /// A message of the app's own under `title`, for what happened without a click right before
    /// it (#394): it stays until closed. `warn`: a failure or a refusal, else good news. Its card's
    /// `pane` is its key, never a pane's leaf id; the same message again replaces it.
    pub fn message(&mut self, title: &str, body: &str, warn: bool) {
        let key = message_key(title, body);
        let kind = if warn { NoticeKind::Message } else { NoticeKind::News };
        let notice = Notice { kind, body: body.into(), color: 0 };
        self.cards.retain(|c| c.pane != key);
        self.cards.push(Card { pane: key, title: title.into(), notice, until: u64::MAX });
    }

    /// Takes the message under `title` saying `body` away: what it said is over. Whether it was up.
    pub fn drop_message(&mut self, title: &str, body: &str) -> bool {
        let (key, before) = (message_key(title, body), self.cards.len());
        self.cards.retain(|c| c.pane != key);
        self.cards.len() != before
    }

    /// Drops the cards whose time is up; whether any went.
    pub fn expire(&mut self, now: u64) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.until > now);
        self.cards.len() != before
    }

    /// Takes the card about `pane` of `kind` away (it was clicked), and returns it.
    pub fn take(&mut self, pane: &str, kind: NoticeKind) -> Option<Card> {
        let at = self.cards.iter().position(|c| c.pane == pane && c.notice.kind == kind)?;
        Some(self.cards.remove(at))
    }

    /// Every card, oldest first: the ones waiting behind the `+N` line too.
    pub fn all(&self) -> &[Card] {
        &self.cards
    }

    /// The cards on screen, oldest first.
    pub fn visible(&self) -> &[Card] {
        &self.cards[self.waiting()..]
    }

    /// The cards waiting behind the `+N` line.
    pub fn waiting(&self) -> usize {
        self.cards.len().saturating_sub(MAX_VISIBLE_NOTICES)
    }

    /// When the next card goes.
    pub fn next_deadline(&self) -> Option<u64> {
        self.cards.iter().map(|c| c.until).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "Editing".into(), ..PulseInfo::default() }
    }

    fn approval(status: Status) -> PulseInfo {
        PulseInfo { needs_approval: true, ..info(status) }
    }

    #[test]
    fn a_pane_is_an_agent_from_its_first_status_until_it_exits() {
        assert!(!is_agent(None));
        assert!(is_agent(Some(&info(Status::Idle))));
        assert!(!is_agent(Some(&info(Status::Exited))));
        let error = PulseInfo { agent: crate::Agent::Program, ..info(Status::Exited) };
        assert!(is_agent(Some(&error)), "#759: a program's error, its shell alive");
    }

    /// #753: minutes up to an hour, then hours up to two days, then days; never a second.
    #[test]
    fn an_age_says_minutes_then_hours_then_days() {
        let min = 60_000;
        let cases = [
            (0, "<1m"),
            (min - 1, "<1m"),
            (min, "1m"),
            (4 * min + 59_999, "4m"),
            (59 * min, "59m"),
            (60 * min, "1h"),
            (47 * 60 * min + 59 * min, "47h"),
            (48 * 60 * min, "2d"),
        ];
        for (ms, want) in cases {
            assert_eq!(age(ms), want, "{ms} ms");
        }
    }

    #[test]
    fn a_come_back_state_is_announced_once_until_the_pane_moves_on() {
        let mut last = None;
        let n = next_notice(Some(&info(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.body.as_str()), (NoticeKind::Input, "Waits for your answer"));
        assert_eq!(n.color, AgentState::NeedsYou.color());
        // The same line again is no transition.
        assert_eq!(next_notice(Some(&info(Status::Waiting)), &mut last), None);
        // Waiting turning into approval is a new thing to answer.
        let n = next_notice(Some(&approval(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.color), (NoticeKind::Approval, AgentState::NeedsYou.color()));
        assert_eq!(n.body, "Wants your approval");
        // Working re-arms; done then speaks, with the turn's duration.
        assert_eq!(next_notice(Some(&info(Status::Working)), &mut last), None);
        assert_eq!(last, None);
        let done = PulseInfo { dur: Some("37s".into()), ..info(Status::Done) };
        let n = next_notice(Some(&done), &mut last).unwrap();
        assert_eq!((n.kind, n.body.as_str()), (NoticeKind::Done, "Done (37s)"));
        assert_eq!(next_notice(None, &mut last), None);
        assert_eq!(next_notice(Some(&info(Status::Done)), &mut last).unwrap().body, "Done");
    }

    /// #510: forged lines that flip done and working cannot raise more than one notice a second.
    #[test]
    fn notices_about_one_pane_are_a_second_apart() {
        use NoticeKind::{Approval, Done, Input};
        let gap = NOTICE_GAP_MS;
        let mut last = None;
        assert!(notice_due(&mut last, Done, 5_000), "the first one goes");
        assert!(!notice_due(&mut last, Done, 5_001));
        assert!(!notice_due(&mut last, Done, 5_000 + gap - 1));
        assert!(notice_due(&mut last, Done, 5_000 + gap));
        assert_eq!(last, Some((5_000 + gap, Done)), "counted from the last one that went");
        assert!(!notice_due(&mut last, Done, 5_000 + gap + 1));
        // A question right after a Done still goes, once: the user must answer it.
        let mut last = Some((9_000, Done));
        assert!(notice_due(&mut last, Approval, 9_001));
        assert!(!notice_due(&mut last, Input, 9_002), "a question after a question waits");
        assert!(!notice_due(&mut last, Done, 9_003));
        let mut last = Some((9_000, Input));
        assert!(!notice_due(&mut last, Approval, 9_500));
        assert!(notice_due(&mut last, Approval, 9_000 + gap));
    }

    #[test]
    fn an_approval_on_a_working_turn_is_no_notice() {
        // Only waiting and done notify; the frame and the inbox show it.
        let mut last = None;
        assert_eq!(next_notice(Some(&approval(Status::Working)), &mut last), None);
    }

    #[test]
    fn an_escalation_says_how_long_it_waits() {
        let n = escalation_notice(WaitKind::Input, 12 * 60_000);
        assert_eq!(n.kind, NoticeKind::Input);
        assert_eq!(n.body, "Still needs you, 12 min");
        assert_eq!(n.color, AgentState::NeedsYou.color());
        let n = escalation_notice(WaitKind::Approval, 10 * 60_000);
        assert_eq!((n.kind, n.body.as_str()), (NoticeKind::Approval, "Still needs you, 10 min"));
    }

    fn notice(kind: NoticeKind) -> Notice {
        Notice { kind, body: "b".into(), color: 0 }
    }

    #[test]
    fn a_repeat_replaces_its_card_and_only_three_show() {
        let mut s = NoticeStack::default();
        s.show("p1", "Fritz", notice(NoticeKind::Input), 0);
        s.show("p1", "Fritz", notice(NoticeKind::Done), 10);
        s.show("p2", "Hans", notice(NoticeKind::Done), 20);
        s.show("p3", "Lene", notice(NoticeKind::Done), 30);
        assert_eq!(s.waiting(), 1);
        let shown: Vec<&str> = s.visible().iter().map(|c| c.pane.as_str()).collect();
        assert_eq!(shown, ["p1", "p2", "p3"]);
        // p1's input card again: it replaces the old one and is the newest.
        s.show("p1", "Fritz", notice(NoticeKind::Input), 40);
        let shown: Vec<(&str, NoticeKind)> =
            s.visible().iter().map(|c| (c.pane.as_str(), c.notice.kind)).collect();
        let want = [("p2", NoticeKind::Done), ("p3", NoticeKind::Done), ("p1", NoticeKind::Input)];
        assert_eq!(shown, want);
        assert_eq!(s.waiting(), 1);
    }

    #[test]
    fn cards_go_on_their_own_time_or_when_clicked() {
        let mut s = NoticeStack::default();
        s.show("p1", "a", notice(NoticeKind::Done), 0);
        s.show("p2", "b", notice(NoticeKind::Done), 1000);
        assert_eq!(s.next_deadline(), Some(NOTICE_MS));
        assert!(!s.expire(NOTICE_MS - 1));
        assert!(s.expire(NOTICE_MS));
        assert_eq!(s.visible().len(), 1);
        assert_eq!(s.take("p2", NoticeKind::Input), None);
        assert_eq!(s.take("p2", NoticeKind::Done).unwrap().pane, "p2");
        assert_eq!(s.take("p2", NoticeKind::Done), None);
        assert_eq!(s.next_deadline(), None);
    }

    #[test]
    fn a_message_stays_until_closed() {
        let mut s = NoticeStack::default();
        s.message("Port forwards", "Port forward Dev is off: Port in use", true);
        s.show("p1", "a", notice(NoticeKind::Done), 0);
        assert!(s.expire(NOTICE_MS));
        assert!(!s.expire(u64::MAX - 1), "a message went by itself");
        let card = s.visible()[0].clone();
        assert_eq!((card.title.as_str(), card.notice.kind), ("Port forwards", NoticeKind::Message));
        assert!(trunkr_core::layout::pane_of(&card.pane).is_none(), "it points at a pane");
        // The same message again is still one card; a click takes it.
        s.message("Port forwards", "Port forward Dev is off: Port in use", true);
        assert_eq!(s.visible().len(), 1);
        assert!(s.take(&card.pane, NoticeKind::Message).is_some());
        assert!(s.visible().is_empty());
    }

    #[test]
    fn messages_pile_up_behind_a_count() {
        let mut s = NoticeStack::default();
        for n in 0..5 {
            s.message("Settings", &format!("message {n}"), n != 0);
        }
        s.show("p1", "a", notice(NoticeKind::Done), 0);
        assert_eq!(s.visible().len(), MAX_VISIBLE_NOTICES);
        assert_eq!(s.waiting(), 3, "the +N over the cards");
        // The newest shows: the agent's card, over the last two messages.
        assert_eq!(s.visible()[2].pane, "p1");
        assert_eq!(s.visible()[1].notice.body, "message 4");
    }

    #[test]
    fn a_message_goes_when_what_it_said_is_over() {
        let mut s = NoticeStack::default();
        s.message("Settings", "Not saved", true);
        s.message("Settings", "Other", true);
        assert!(!s.drop_message("Account", "Not saved"));
        assert!(s.drop_message("Settings", "Not saved"));
        assert!(!s.drop_message("Settings", "Not saved"), "twice");
        let left: Vec<&str> = s.visible().iter().map(|c| c.notice.body.as_str()).collect();
        assert_eq!(left, ["Other"]);
    }
}
