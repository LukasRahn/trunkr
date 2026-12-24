//! What the window shows of a pane's status, UI-free: the header's status line and its frame blink
//! (Electron's `terminal-pane.ts` `renderStatus` at 1d9af70f), the sidebar's words and dots
//! (`sidebar-model.ts`), and the notices a status gives (`app-shell.ts` `handlePaneStatus`,
//! `escalate`; `notify-toast.ts` for the in-app cards).

use manifold_config::format::js_number;

use crate::wait::{WaitKind, wait_kind_of, waited_label};
use crate::{APPROVAL_COLOR, APPROVAL_LABEL, INPUT_LABEL, PulseInfo, Status};

/// The header's status line, its parts in order: the label (approval's own while a prompt is
/// up), the detail, then with `telemetry` (`settings.pulse.telemetry`) the mode, `⚙<subagents>`
/// and the turn's duration. The header keeps the label apart and joins the rest with ` · `.
pub fn status_parts(info: &PulseInfo, telemetry: bool) -> Vec<String> {
    let label = if info.needs_approval { APPROVAL_LABEL } else { info.label.as_str() };
    let mut parts = vec![label.to_owned()];
    parts.extend(info.detail.iter().filter(|d| !d.is_empty()).cloned());
    if telemetry {
        parts.extend(info.mode.iter().filter(|m| !m.is_empty()).cloned());
        // JavaScript's `if (sub)`: 0 and NaN say nothing.
        if let Some(sub) = info.sub.filter(|s| *s != 0.0 && !s.is_nan()) {
            parts.push(format!("\u{2699}{}", js_number(sub)));
        }
        parts.extend(info.dur.iter().filter(|d| !d.is_empty()).cloned());
    }
    parts
}

/// A status that waits on the user or reports a finished turn (`loudStatus`): its text takes the
/// Pulse colour instead of the dim one.
pub fn loud(info: &PulseInfo) -> bool {
    info.needs_approval || matches!(info.status, Status::Waiting | Status::Done)
}

/// The colour a pane's frame blinks in, or `None` for a still frame: blocked on the user (the
/// approval orange, or the waiting amber for input) or finished (the done blue). Done goes past
/// [`wait_kind_of`] on purpose: it blocks nothing, so it stays out of the escalation.
pub fn blink_color(info: Option<&PulseInfo>) -> Option<u32> {
    match wait_kind_of(info) {
        Some(WaitKind::Approval) => Some(APPROVAL_COLOR),
        Some(WaitKind::Input) => Some(Status::Waiting.color()),
        None => info.filter(|i| i.status == Status::Done).map(|_| Status::Done.color()),
    }
}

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

/// A pane's word in the sidebar (`paneStatusText`): the state that wants the user, the working
/// label, and nothing for an idle pane or none at all, whose dot says it. Approval, input and work
/// in the header's own words ([`status_parts`]), so both name a state the same.
pub fn status_word(info: Option<&PulseInfo>) -> Option<String> {
    let info = info?;
    if info.needs_approval {
        return Some(APPROVAL_LABEL.into());
    }
    // An empty label is no word: the row lays out as for none (#838).
    let label = || Some(info.label.clone()).filter(|l| !l.is_empty());
    match info.status {
        Status::Done => Some("Done".into()),
        // A program's OSC 7501 `error` (#759) says so, its shell still runs.
        Status::Exited if info.agent == crate::Agent::Program => label(),
        Status::Exited => Some("Exited".into()),
        Status::Working | Status::Waiting => label(),
        Status::Idle => None,
    }
}

/// What a sidebar row's dot stands for: one pane's status, or a tab's most urgent one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStatus {
    Approval,
    Pulse(Status),
}

/// Attention first (`aggregateStatus`'s `PRIORITY`).
const PRIORITY: [Status; 5] =
    [Status::Waiting, Status::Working, Status::Done, Status::Exited, Status::Idle];

/// The dot of a row over `panes` (a tab's, or one pane's): a pane waiting for a permission wins
/// outright, else the most urgent status; `None` for a row where no pane has one (a hollow ring).
pub fn row_status<'a>(panes: impl IntoIterator<Item = Option<&'a PulseInfo>>) -> Option<RowStatus> {
    let mut best: Option<usize> = None;
    for info in panes.into_iter().flatten() {
        if info.needs_approval {
            return Some(RowStatus::Approval);
        }
        let rank = PRIORITY.iter().position(|s| *s == info.status);
        best = match (best, rank) {
            (Some(b), Some(r)) => Some(b.min(r)),
            (b, r) => b.or(r),
        };
    }
    best.map(|b| RowStatus::Pulse(PRIORITY[b]))
}

impl RowStatus {
    /// One pane's: a permission prompt over its status.
    pub fn of(info: &PulseInfo) -> RowStatus {
        if info.needs_approval { RowStatus::Approval } else { RowStatus::Pulse(info.status) }
    }

    /// The dot's fill (`dotColor`).
    pub fn dot_color(self) -> u32 {
        match self {
            RowStatus::Approval => APPROVAL_COLOR,
            RowStatus::Pulse(s) => s.color(),
        }
    }

    /// The badge of a state that waits on the user (#752), its words and colour: the same in the
    /// sidebar, the pane header and Activity.
    pub fn badge(self) -> Option<(&'static str, u32)> {
        match self {
            RowStatus::Approval => Some((APPROVAL_LABEL, APPROVAL_COLOR)),
            RowStatus::Pulse(Status::Waiting) => Some((INPUT_LABEL, Status::Waiting.color())),
            RowStatus::Pulse(_) => None,
        }
    }

    /// The colour of a pane row's word (`wordColor`): the four states that want a look; the
    /// others keep the row's own.
    pub fn word_color(self) -> Option<u32> {
        match self {
            RowStatus::Approval => Some(APPROVAL_COLOR),
            RowStatus::Pulse(s @ (Status::Waiting | Status::Done | Status::Exited)) => {
                Some(s.color())
            }
            RowStatus::Pulse(_) => None,
        }
    }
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
    let (kind, body) = if info.needs_approval {
        (NoticeKind::Approval, APPROVAL_LABEL.to_owned())
    } else if waiting {
        (NoticeKind::Input, "Needs your input".to_owned())
    } else {
        let done = info.dur.as_deref().map_or("Done".to_owned(), |d| format!("Done ({d})"));
        (NoticeKind::Done, done)
    };
    Some(Notice { kind, body, color: info.color() })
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

/// The second word about a pane blocked for too long ([`crate::wait::due_escalations`]): it
/// leads with how long it has waited.
pub fn escalation_notice(kind: WaitKind, waited_ms: i64) -> Notice {
    let (kind, what, color) = match kind {
        WaitKind::Approval => (NoticeKind::Approval, APPROVAL_LABEL, APPROVAL_COLOR),
        WaitKind::Input => (NoticeKind::Input, "Needs your input", Status::Waiting.color()),
    };
    Notice { kind, body: format!("{what}, waiting {}", waited_label(waited_ms)), color }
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
    use crate::Key;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "Editing".into(), ..PulseInfo::default() }
    }

    fn approval(status: Status) -> PulseInfo {
        PulseInfo { needs_approval: true, ..info(status) }
    }

    #[test]
    fn the_status_line_is_label_detail_then_telemetry() {
        let p = PulseInfo {
            key: Some(Key::Editing),
            detail: Some("badge.ts".into()),
            mode: Some("PLAN".into()),
            sub: Some(2.0),
            dur: Some("1m4s".into()),
            ..info(Status::Working)
        };
        assert_eq!(status_parts(&p, true), ["Editing", "badge.ts", "PLAN", "\u{2699}2", "1m4s"]);
        assert_eq!(status_parts(&p, false), ["Editing", "badge.ts"]);
        // Approval names itself, whatever the label says.
        let a = PulseInfo { detail: None, ..approval(Status::Waiting) };
        assert_eq!(status_parts(&a, true), [APPROVAL_LABEL]);
        // No subagents, a fractional count as JavaScript writes it.
        let none = PulseInfo { sub: Some(0.0), ..info(Status::Working) };
        assert_eq!(status_parts(&none, true).len(), 1);
        let half = PulseInfo { sub: Some(1.5), ..info(Status::Working) };
        assert_eq!(status_parts(&half, true)[1], "\u{2699}1.5");
    }

    #[test]
    fn loud_is_what_wants_the_user() {
        assert!(loud(&info(Status::Waiting)));
        assert!(loud(&info(Status::Done)));
        assert!(loud(&approval(Status::Working)));
        for s in [Status::Working, Status::Idle, Status::Exited] {
            assert!(!loud(&info(s)), "{s:?}");
        }
    }

    #[test]
    fn status_words_are_readable_on_every_theme() {
        use manifold_core::chrome::Rgba;
        use manifold_core::contrast::{contrast_ratio, relative_luminance};
        use manifold_core::palette::{Rgb, ThemeId};
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let words = [Status::Working, Status::Waiting, Status::Done, Status::Exited]
            .map(Status::color)
            .into_iter()
            .chain([APPROVAL_COLOR]);
        for id in ThemeId::ALL {
            let t = id.chrome();
            // The pane header's ground, and an active sidebar row's.
            for bg in [t.bg, t.bg_active] {
                for c in words.clone() {
                    let text = Rgba::hex(c).readable_on(bg);
                    let ratio = contrast_ratio(lum(bg), lum(text));
                    assert!(ratio >= 4.5, "{id:?} {c:06x} on {bg:?}: {text:?} at {ratio:.2}");
                }
            }
        }
        // Light was at 1.8 to 3.2; Graphite already reads them, so its words keep the colours.
        let done = Rgba::hex(Status::Done.color());
        assert_ne!(done.readable_on(ThemeId::Light.chrome().bg), done);
        let graphite = ThemeId::Graphite.chrome();
        for c in words {
            assert_eq!(Rgba::hex(c).readable_on(graphite.bg), Rgba::hex(c));
        }
    }

    #[test]
    fn the_frame_blinks_while_blocked_or_done() {
        assert_eq!(blink_color(Some(&approval(Status::Working))), Some(APPROVAL_COLOR));
        assert_eq!(blink_color(Some(&info(Status::Waiting))), Some(Status::Waiting.color()));
        assert_eq!(blink_color(Some(&info(Status::Done))), Some(Status::Done.color()));
        for s in [Status::Working, Status::Idle, Status::Exited] {
            assert_eq!(blink_color(Some(&info(s))), None, "{s:?}");
        }
        assert_eq!(blink_color(None), None);
    }

    #[test]
    fn a_pane_is_an_agent_from_its_first_status_until_it_exits() {
        assert!(!is_agent(None));
        assert!(is_agent(Some(&info(Status::Idle))));
        assert!(!is_agent(Some(&info(Status::Exited))));
        let error = PulseInfo { agent: crate::Agent::Program, ..info(Status::Exited) };
        assert!(is_agent(Some(&error)), "#759: a program's error, its shell alive");
    }

    #[test]
    fn the_sidebar_word_names_what_wants_a_look() {
        assert_eq!(status_word(Some(&approval(Status::Done))).as_deref(), Some("Needs approval"));
        let input = PulseInfo { label: "Needs input".into(), ..info(Status::Waiting) };
        assert_eq!(status_word(Some(&input)).as_deref(), Some("Needs input"));
        // The header's first word for the same state.
        for p in [approval(Status::Waiting), input, info(Status::Working)] {
            assert_eq!(status_word(Some(&p)), Some(status_parts(&p, false).swap_remove(0)));
        }
        assert_eq!(status_word(Some(&info(Status::Done))).as_deref(), Some("Done"));
        assert_eq!(status_word(Some(&info(Status::Exited))).as_deref(), Some("Exited"));
        // #759: a program's OSC 7501 error in its own word.
        let error = PulseInfo {
            agent: crate::Agent::Program,
            label: "Error".into(),
            ..info(Status::Exited)
        };
        assert_eq!(status_word(Some(&error)).as_deref(), Some("Error"));
        assert_eq!(status_word(Some(&info(Status::Working))).as_deref(), Some("Editing"));
        assert_eq!(status_word(Some(&info(Status::Idle))), None);
        assert_eq!(status_word(None), None);
        let blank = PulseInfo { label: String::new(), ..info(Status::Working) };
        assert_eq!(status_word(Some(&blank)), None, "#838: an empty label is no word");
    }

    #[test]
    fn a_row_shows_its_most_urgent_pane() {
        let (work, wait, done, idle) =
            (info(Status::Working), info(Status::Waiting), info(Status::Done), info(Status::Idle));
        let row = |ps: &[Option<&PulseInfo>]| row_status(ps.iter().copied());
        assert_eq!(row(&[Some(&done), Some(&work)]), Some(RowStatus::Pulse(Status::Working)));
        assert_eq!(row(&[Some(&work), Some(&wait)]), Some(RowStatus::Pulse(Status::Waiting)));
        assert_eq!(row(&[None, Some(&idle)]), Some(RowStatus::Pulse(Status::Idle)));
        let appr = approval(Status::Idle);
        assert_eq!(row(&[Some(&wait), Some(&appr)]), Some(RowStatus::Approval));
        assert_eq!(row(&[None, None]), None);
        assert_eq!(row(&[]), None);
    }

    /// #752: only a wait on the user has a badge, in its own words and colour; a permission
    /// prompt is that wait whatever the turn reads.
    #[test]
    fn only_a_wait_on_the_user_has_a_badge() {
        let waiting = Status::Waiting.color();
        assert_eq!(RowStatus::of(&approval(Status::Working)), RowStatus::Approval);
        assert_eq!(RowStatus::Approval.badge(), Some(("Needs approval", APPROVAL_COLOR)));
        assert_eq!(RowStatus::of(&info(Status::Waiting)).badge(), Some(("Needs input", waiting)));
        for quiet in [Status::Working, Status::Done, Status::Idle, Status::Exited] {
            assert_eq!(RowStatus::Pulse(quiet).badge(), None, "{quiet:?}");
        }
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
    fn dots_and_words_take_the_status_colours() {
        assert_eq!(RowStatus::Approval.dot_color(), APPROVAL_COLOR);
        assert_eq!(RowStatus::Pulse(Status::Idle).dot_color(), Status::Idle.color());
        assert_eq!(RowStatus::Approval.word_color(), Some(APPROVAL_COLOR));
        for s in [Status::Waiting, Status::Done, Status::Exited] {
            assert_eq!(RowStatus::Pulse(s).word_color(), Some(s.color()));
        }
        for s in [Status::Working, Status::Idle] {
            assert_eq!(RowStatus::Pulse(s).word_color(), None);
        }
    }

    #[test]
    fn a_come_back_state_is_announced_once_until_the_pane_moves_on() {
        let mut last = None;
        let n = next_notice(Some(&info(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.body.as_str()), (NoticeKind::Input, "Needs your input"));
        assert_eq!(n.color, Status::Waiting.color());
        // The same line again is no transition.
        assert_eq!(next_notice(Some(&info(Status::Waiting)), &mut last), None);
        // Waiting turning into approval is a new thing to answer.
        let n = next_notice(Some(&approval(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.color), (NoticeKind::Approval, APPROVAL_COLOR));
        assert_eq!(n.body, APPROVAL_LABEL);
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
        // Electron's rule: only waiting and done notify; the frame and the inbox show it.
        let mut last = None;
        assert_eq!(next_notice(Some(&approval(Status::Working)), &mut last), None);
    }

    #[test]
    fn an_escalation_leads_with_the_wait() {
        let n = escalation_notice(WaitKind::Input, 12 * 60_000);
        assert_eq!(n.kind, NoticeKind::Input);
        assert_eq!(n.body, "Needs your input, waiting 12 min");
        assert_eq!(n.color, Status::Waiting.color());
        let n = escalation_notice(WaitKind::Approval, 10 * 60_000);
        assert_eq!(n.kind, NoticeKind::Approval);
        assert_eq!(n.body, "Needs approval, waiting 10 min");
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
        assert!(manifold_core::layout::pane_of(&card.pane).is_none(), "it points at a pane");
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
