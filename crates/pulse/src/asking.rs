//! A permission prompt or a question of Claude Code's, from the moment it is on the screen until it
//! is answered.
//!
//! The hook hears of a permission prompt at once (`PermissionRequest`), but also of one that never
//! comes up, as another hook of the user's answers it, and nothing at all of a refusal: a "No" or an
//! Esc runs no hook. So its line is held for a moment ([`HOLD`]) and compared with what else tells:
//! - What Claude Code says of itself (OSC 7501, [`crate::program`]) where the terminal answered that
//!   it speaks it: blocked while something waits for the user, working or idle once it is answered.
//! - In tmux, which does not hand that on, the screen: a question stands in the place of the field
//!   the user writes in, which comes back with the answer. The title's mark says then whether Claude
//!   works on: it turns while it works. Alone it is no word of a question, as Claude Code 2.1.141 has
//!   it turning there too.
//!
//! Claude Code tells of the same prompt again after 6 s (`Notification`): here that only confirms
//! it, and it is all there is of one from a version without the first hook.

use std::time::{Duration, Instant};

use crate::{Agent, Key, PulseInfo, Status, at_rest, in_turn};

/// How long a permission prompt must stand before the user hears of it: another hook that answers it
/// has done so by then, and it is drawn.
const HOLD: Duration = Duration::from_millis(500);
/// How long one is waited for that does not come up: Claude Code's second word is here by then.
const GIVE_UP: Duration = Duration::from_secs(10);

/// What a pane knows of its Claude Code's questions.
#[derive(Debug, Default)]
pub struct Asking {
    /// What Claude Code last said of itself; `None` where the terminal does not hear it.
    said: Option<Status>,
    /// Its title's mark turns.
    turns: bool,
    /// Its field to write in was seen on this screen: one that is missing says something.
    known: bool,
    /// The line of a permission prompt that is yet to be shown, and when it came.
    held: Option<(PulseInfo, Instant)>,
    /// The question the pane waits at was seen on the screen.
    stood: bool,
}

/// Whether `info` is Claude Code's and waits for the user.
fn waits(info: Option<&PulseInfo>) -> bool {
    info.is_some_and(|info| info.agent == Agent::Claude && info.status == Status::Waiting)
}

/// Whether the title's mark turns: a circle's half, or a Braille pattern in an older version.
fn turning(title: Option<&str>) -> bool {
    let mut chars = title.unwrap_or_default().chars();
    matches!(chars.next(), Some('\u{25d0}'..='\u{25d3}' | '\u{2801}'..='\u{28ff}'))
        && chars.next() == Some(' ')
}

/// Whether no agent has spoken in the pane yet, whose last status is `current`, or its session ended.
fn is_first(current: Option<&PulseInfo>) -> bool {
    current.is_none_or(|info| info.key == Some(Key::Idle))
}

/// The status after the question `info` was answered: Claude Code `works` on, or is at its prompt.
fn goes_on(info: &PulseInfo, works: bool) -> PulseInfo {
    if works { in_turn(info) } else { at_rest(info) }
}

/// What a pane shows after the line `line` of a question, by what Claude Code then said of itself:
/// `None` while it stands, and for any other line.
pub fn after(line: Option<&PulseInfo>, said: &PulseInfo) -> Option<PulseInfo> {
    let over = said.status != Status::Waiting && said.key != Some(Key::Idle);
    let line = line.filter(|_| over && waits(line))?;
    Some(goes_on(line, said.status == Status::Working))
}

impl Asking {
    /// Whether Claude Code says its state itself. It leaves its title's mark out then.
    pub fn speaks(&self) -> bool {
        self.said.is_some()
    }

    /// Whether it says itself when the question it waits at is over, whatever key the user pressed.
    pub fn tells_the_end(&self) -> bool {
        self.said == Some(Status::Waiting)
    }

    /// A status `info` came while the pane shows `current`: what it shows now, or `None` for no
    /// change. `field`: whether the screen has the field to write in.
    pub fn hears(
        &mut self,
        info: PulseInfo,
        current: Option<&PulseInfo>,
        now: Instant,
        field: impl Fn() -> bool,
    ) -> Option<PulseInfo> {
        if info.agent != Agent::Claude {
            *self = Asking::default();
            return Some(info);
        }
        // A pane that comes back to its terminal hears the last line there was: also of a question that
        // was answered meanwhile.
        let first = is_first(current);
        match info.status {
            Status::Waiting if info.needs_approval || first => {
                // The same one again.
                if waits(current) {
                    return None;
                }
                // Asked before the pane came back, and Claude Code said so too.
                if first && self.said == Some(Status::Waiting) {
                    return Some(self.shows(info));
                }
                match &self.held {
                    None => self.held = Some((info, now)),
                    Some((_, came)) if now < *came + HOLD => {}
                    Some(_) => return Some(self.shows(info)),
                }
                None
            }
            Status::Waiting => Some(self.shows(info)),
            Status::Working | Status::Done => {
                if self.said.is_none() && !self.known {
                    self.known = field();
                }
                // Not of the question that stands: one of a subagent's beside others that work on.
                (!(waits(current) && self.stands(field))).then_some(info)
            }
            // A session began or ended.
            Status::Idle | Status::Exited => {
                *self = Asking { turns: self.turns, ..Asking::default() };
                Some(info)
            }
        }
    }

    fn shows(&mut self, info: PulseInfo) -> PulseInfo {
        (self.held, self.stood) = (None, false);
        info
    }

    /// Whether the question the pane waits at is still there, as far as anything tells.
    fn stands(&self, field: impl Fn() -> bool) -> bool {
        match self.said {
            Some(said) => said == Status::Waiting,
            None => self.known && !field(),
        }
    }

    /// Claude Code says `status` of itself while the pane shows `current`: what that makes of a
    /// question, or `None`.
    pub fn says(&mut self, status: &PulseInfo, current: Option<&PulseInfo>) -> Option<PulseInfo> {
        // Taken back, it says nothing: it quits, and asks nothing any more.
        let status = (status.key != Some(Key::Idle)).then_some(status.status);
        if status.is_none() {
            self.held = None;
        }
        let was = std::mem::replace(&mut self.said, status);
        if self.said == was {
            return None;
        }
        match self.said? {
            Status::Waiting => return None,
            // Answered, perhaps before the user heard of it.
            _ if self.stood || was == Some(Status::Waiting) => self.held = None,
            // What it did before the question that comes up just now.
            Status::Working => return None,
            _ => {}
        }
        // Refused before the user heard of it: no hook says that the turn is over.
        let refused = was == Some(Status::Waiting) && self.said != Some(Status::Working);
        let works = |info: &&PulseInfo| {
            refused && info.agent == Agent::Claude && info.status == Status::Working
        };
        current.filter(works).map(at_rest).or_else(|| self.answered(current))
    }

    /// The terminal's title is `title` now, while the pane shows `current`.
    pub fn titled(
        &mut self,
        title: Option<&str>,
        current: Option<&PulseInfo>,
    ) -> Option<PulseInfo> {
        let was = std::mem::replace(&mut self.turns, turning(title));
        // It stood still at the question.
        let goes_on = self.turns && !was && self.said.is_none();
        goes_on.then(|| self.answered(current)).flatten()
    }

    /// The status after the question in `current`.
    fn answered(&self, current: Option<&PulseInfo>) -> Option<PulseInfo> {
        let works = match self.said {
            Some(said) => said == Status::Working,
            None => self.turns,
        };
        current.filter(|_| waits(current)).map(|info| goes_on(info, works))
    }

    /// Whether the screen is to be looked at soon, though nothing more may be written to it.
    pub fn holds(&self) -> bool {
        self.held.is_some()
    }

    /// Whether it is to be looked at after output, while the pane shows `current`.
    pub fn looks(&self, current: Option<&PulseInfo>) -> bool {
        self.holds() || self.said.is_none() && waits(current)
    }

    /// A look at the screen while the pane shows `current`: what it shows now, or `None`. `field`:
    /// whether the screen has the field to write in.
    pub fn look(
        &mut self,
        field: bool,
        current: Option<&PulseInfo>,
        now: Instant,
    ) -> Option<PulseInfo> {
        self.known |= field;
        if current.is_some_and(|info| info.status == Status::Exited) {
            self.held = None;
        }
        if let Some((info, came)) = self.held.take_if(|(_, came)| now >= *came + HOLD) {
            if self.said.map_or(!field, |said| said == Status::Waiting) {
                self.stood = true;
                return Some(info);
            }
            // It is all the pane knows.
            let after = is_first(current).then(|| self.answered(Some(&info))).flatten();
            self.held = (now < came + GIVE_UP).then_some((info, came));
            return after;
        }
        if self.said.is_some() || !waits(current) {
            return None;
        }
        self.stood |= !field;
        (field && self.stood).then(|| self.answered(current)).flatten()
    }

    /// Nothing is asked any more: its program ended, or a key of the user's ended the question.
    pub fn forget(&mut self) {
        self.held = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{Asking, GIVE_UP, HOLD};
    use crate::state::{AgentState, shown_state};
    use crate::{Agent, Key, PulseInfo, Status, parse_pulse_osc, program};
    use std::time::{Duration, Instant};

    const APPROVE: &str = r#"{"k":"input","label":"Needs input","needsApproval":true}"#;
    const ASK: &str = r#"{"k":"input","label":"Needs input"}"#;
    const WORKS: &str = r#"{"k":"shell","label":"Shell"}"#;
    const DONE: &str = r#"{"k":"done","label":"Done"}"#;
    const REST: &str = "\u{2733} Build the shop";
    const TURNS: &str = "\u{25d0} Build the shop";

    /// A pane, whose screen has the field to write in or not, and how often it told of a question.
    struct Pane {
        asking: Asking,
        shows: Option<PulseInfo>,
        field: bool,
        now: Instant,
        asked: usize,
    }

    /// One at work: its Claude Code reports itself, or runs in tmux and shows its field.
    fn pane(speaks: bool) -> Pane {
        let now = Instant::now();
        let mut pane = Pane { asking: Asking::default(), shows: None, field: true, now, asked: 0 };
        if speaks {
            pane.says("working");
        } else {
            pane.titled(TURNS);
        }
        pane.hears(WORKS);
        pane
    }

    impl Pane {
        fn takes(&mut self, info: Option<PulseInfo>) {
            if let Some(info) = info {
                self.asked += usize::from(info.status == Status::Waiting);
                self.shows = Some(info);
            }
        }

        fn hears(&mut self, line: &str) {
            let info = parse_pulse_osc(&format!("trunkr;{line}")).unwrap();
            let field = self.field;
            let info = self.asking.hears(info, self.shows.as_ref(), self.now, || field);
            self.takes(info);
        }

        fn says(&mut self, state: &str) {
            let Some(program::Report::Status(info)) = program::parse(&format!("state={state}"))
            else {
                panic!("{state}")
            };
            let info = self.asking.says(&info, self.shows.as_ref());
            self.takes(info);
        }

        fn titled(&mut self, title: &str) {
            let info = self.asking.titled(Some(title), self.shows.as_ref());
            self.takes(info);
        }

        /// So much later it is looked at the screen, if anything asks for that.
        fn passes(&mut self, time: Duration) {
            self.now += time;
            if self.asking.looks(self.shows.as_ref()) {
                let info = self.asking.look(self.field, self.shows.as_ref(), self.now);
                self.takes(info);
            }
        }

        /// The question is drawn, or goes.
        fn draws(&mut self, question: bool) {
            self.field = !question;
        }

        fn state(&self) -> Option<AgentState> {
            shown_state(self.shows.as_ref(), false)
        }
    }

    const NEEDS_YOU: Option<AgentState> = Some(AgentState::NeedsYou);
    const WORKING: Option<AgentState> = Some(AgentState::Working);

    #[test]
    fn a_permission_prompt_is_told_once_and_soon() {
        for speaks in [true, false] {
            let mut pane = pane(speaks);
            pane.hears(APPROVE);
            assert_eq!(pane.state(), WORKING, "it may never come up");
            pane.draws(true);
            match speaks {
                true => pane.says("blocked:kind=permission"),
                false => pane.titled(REST),
            }
            pane.passes(HOLD);
            assert_eq!((pane.state(), pane.asked), (NEEDS_YOU, 1));
            assert!(pane.shows.as_ref().is_some_and(|info| info.needs_approval));
            // Claude Code's second word for the same one.
            pane.passes(Duration::from_secs(6));
            pane.hears(APPROVE);
            pane.passes(HOLD);
            assert_eq!((pane.state(), pane.asked), (NEEDS_YOU, 1), "told twice");
        }
    }

    /// No hook runs at a "No" or an Esc, and a "Yes" is heard of only once the tool ended.
    #[test]
    fn an_answered_or_refused_question_is_over_at_once() {
        for question in [APPROVE, ASK] {
            let asked = |speaks| {
                let mut pane = pane(speaks);
                pane.hears(question);
                pane.draws(true);
                match speaks {
                    true => pane.says("blocked"),
                    false => pane.titled(REST),
                }
                pane.passes(HOLD);
                assert_eq!(pane.state(), NEEDS_YOU);
                pane.passes(Duration::from_secs(60));
                assert_eq!(pane.state(), NEEDS_YOU, "it stands");
                pane
            };
            let mut yes = asked(true);
            yes.says("working");
            assert_eq!(yes.state(), WORKING);
            let mut no = asked(true);
            no.says("idle");
            assert_eq!((no.state(), no.shows.unwrap().label.as_str()), (None, "Ready"));

            let mut yes = asked(false);
            yes.draws(false);
            yes.titled(TURNS);
            assert_eq!(yes.state(), WORKING);
            let mut no = asked(false);
            no.draws(false);
            no.passes(HOLD);
            assert_eq!((no.state(), no.shows.unwrap().label.as_str()), (None, "Ready"));
            // An older version's mark turned at the question as well.
            let mut yes = asked(false);
            yes.asking.turns = true;
            yes.passes(HOLD);
            assert_eq!(yes.state(), NEEDS_YOU);
            yes.draws(false);
            yes.passes(HOLD);
            assert_eq!(yes.state(), WORKING);
        }
    }

    /// No hook runs at the yes: the prompt's own line said what comes then.
    #[test]
    fn once_allowed_it_does_what_it_asked_for() {
        let asks = r#"{"k":"input","needsApproval":true,"then":{"k":"shell","detail":"npm test"}}"#;
        for (says, key, detail) in
            [("working", Key::Shell, Some("npm test")), ("idle", Key::Ready, None)]
        {
            let mut pane = pane(true);
            pane.hears(asks);
            pane.says("blocked");
            pane.passes(HOLD);
            assert_eq!(pane.state(), NEEDS_YOU);
            pane.says(says);
            let shows = pane.shows.unwrap();
            assert_eq!((shows.key, shows.detail.as_deref()), (Some(key), detail));
        }
    }

    /// Another hook of the user's allows it: no question came up, or for a blink only.
    #[test]
    fn a_prompt_another_hook_answers_is_never_told() {
        let mut quick = pane(true);
        quick.hears(APPROVE);
        quick.says("blocked:kind=permission");
        quick.passes(Duration::from_millis(350));
        quick.says("working");
        quick.passes(HOLD);
        assert_eq!((quick.state(), quick.asked), (WORKING, 0));
        assert!(!quick.asking.holds());

        for speaks in [true, false] {
            let mut pane = pane(speaks);
            pane.hears(APPROVE);
            pane.hears(APPROVE);
            pane.passes(HOLD);
            pane.passes(GIVE_UP);
            assert_eq!((pane.state(), pane.asked), (WORKING, 0));
            assert!(!pane.asking.holds(), "it is looked at for good");
        }
    }

    /// One that quits a moment after another hook allowed a tool leaves the shell's screen, which has
    /// no field to write in either: that is no question.
    #[test]
    fn one_that_quit_asks_nothing_any_more() {
        let mut pane = pane(true);
        pane.hears(APPROVE);
        pane.says("clear");
        pane.draws(true);
        pane.passes(HOLD);
        assert_eq!((pane.state(), pane.asked), (WORKING, 0));
        assert!(!pane.asking.holds());
    }

    /// A "No" or an Esc in the first moment, before the user heard of the question.
    #[test]
    fn one_refused_at_once_does_not_work_on() {
        let mut pane = pane(true);
        pane.hears(APPROVE);
        pane.says("blocked:kind=permission");
        pane.passes(Duration::from_millis(200));
        pane.says("idle");
        pane.passes(HOLD);
        assert_eq!((pane.state(), pane.asked), (None, 0));
        assert_eq!(pane.shows.unwrap().label, "Ready");
        assert!(!pane.asking.holds());
    }

    /// Where neither Claude Code nor the screen says so, its second word is what it was: enough.
    #[test]
    fn claude_codes_second_word_needs_no_proof() {
        let mut pane = pane(true);
        pane.hears(APPROVE);
        pane.passes(HOLD);
        assert_eq!(pane.state(), WORKING);
        pane.passes(Duration::from_secs(6));
        pane.hears(APPROVE);
        assert_eq!(pane.state(), NEEDS_YOU);
    }

    /// Subagents beside the one that asks work on, and the main agent's turn may end.
    #[test]
    fn what_others_do_does_not_end_a_question() {
        for speaks in [true, false] {
            let mut pane = pane(speaks);
            pane.hears(APPROVE);
            pane.draws(true);
            if speaks {
                pane.says("blocked:kind=permission");
            }
            pane.passes(HOLD);
            for line in [WORKS, DONE] {
                pane.hears(line);
                assert_eq!(pane.state(), NEEDS_YOU, "{line}");
            }
            pane.draws(false);
            if speaks {
                pane.says("working");
            }
            pane.hears(DONE);
            assert_eq!(pane.state(), Some(AgentState::Done));
        }
        // A screen that was never seen without a question proves none.
        let mut unknown = Pane { field: false, ..pane(false) };
        unknown.asking.known = false;
        unknown.hears(APPROVE);
        unknown.passes(HOLD);
        assert_eq!(unknown.state(), NEEDS_YOU);
        unknown.hears(WORKS);
        assert_eq!(unknown.state(), WORKING);
    }

    /// The last line in a server's tmux is of a question that was refused while nobody was there.
    #[test]
    fn a_pane_that_comes_back_does_not_show_a_question_that_is_gone() {
        let back = |field| {
            let mut pane = pane(false);
            (pane.asking, pane.shows, pane.field) = (Asking::default(), None, field);
            pane.titled(REST);
            pane.hears(APPROVE);
            pane.passes(HOLD);
            pane
        };
        assert_eq!(back(false).state(), NEEDS_YOU);
        let gone = back(true);
        assert_eq!((gone.state(), gone.shows.unwrap().label.as_str()), (None, "Ready"));

        // Here its terminal kept what Claude Code said of itself, unless the line came after that.
        for (said, line) in [(Some("working"), APPROVE), (Some("working"), ASK), (None, APPROVE)] {
            let mut pane = pane(true);
            (pane.asking, pane.shows) = (Asking::default(), None);
            if let Some(said) = said {
                pane.says(said);
            }
            pane.hears(line);
            pane.draws(said.is_none());
            pane.passes(HOLD);
            assert_eq!(pane.state(), if said.is_some() { WORKING } else { NEEDS_YOU }, "{line}");
            pane.says("working");
            assert_eq!(pane.state(), WORKING);
        }
    }

    #[test]
    fn a_question_that_stood_while_nobody_was_there_is_told_at_once() {
        let mut pane = pane(true);
        (pane.asking, pane.shows) = (Asking::default(), None);
        pane.says("blocked:kind=permission");
        pane.hears(APPROVE);
        assert_eq!((pane.state(), pane.asked), (NEEDS_YOU, 1));
    }

    #[test]
    fn an_end_ends_the_question_and_other_agents_are_left_alone() {
        let mut ended = pane(true);
        ended.hears(APPROVE);
        ended.hears(r#"{"k":"idle","label":"Idle"}"#);
        assert!(!ended.asking.holds() && !ended.asking.speaks());

        let mut died = pane(false);
        died.hears(APPROVE);
        died.shows = Some(PulseInfo { status: Status::Exited, ..PulseInfo::default() });
        died.draws(true);
        died.passes(HOLD);
        assert_eq!(died.asked, 0, "its shell is gone");

        let mut other = pane(true);
        other.hears(
            r#"{"k":"input","label":"Needs input","needsApproval":true,"agent":"opencode"}"#,
        );
        assert_eq!(other.state(), NEEDS_YOU);
        assert!(!other.asking.looks(other.shows.as_ref()));
        other.says("working");
        assert_eq!(other.shows.unwrap().agent, Agent::OpenCode);
    }
}
