//! The introduction of a new computer, its UI-free half: the steps of the page that comes up at the
//! first start, how far this device got, and the short tour of the window after it.
//!
//! How far it got is the config's `ui.firstSteps`: the step that shows, or [`DONE`]. `ui` does not
//! ride sync, so each device has an introduction of its own. A config without the key is one from
//! before it, or one taken over: whoever has that is not new here.

use serde_json::Value;

use crate::keybindings::Action;
use crate::placement::Rect;

/// The key in the config's `ui`.
pub const KEY: &str = "firstSteps";
/// What it holds once the introduction was gone through, or left.
pub const DONE: &str = "done";

/// A step of the introduction. Everything it sets is a setting like any other, and applies at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Look,
    Basics,
    Agent,
    Away,
    Account,
    Project,
}

impl Step {
    /// In the order they come: what shows at once first, then what the window is about, and the
    /// account only once there is something to take along.
    pub const ALL: [Step; 6] =
        [Step::Look, Step::Basics, Step::Agent, Step::Away, Step::Account, Step::Project];

    /// As the config names it, never renamed.
    pub fn id(self) -> &'static str {
        match self {
            Step::Look => "look",
            Step::Basics => "basics",
            Step::Agent => "agent",
            Step::Away => "away",
            Step::Account => "account",
            Step::Project => "project",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Step::Look => "Make it yours",
            Step::Basics => "How it fits together",
            Step::Agent => "Who works with you",
            Step::Away => "While you are away",
            Step::Account => "Take it with you",
            Step::Project => "Where to begin",
        }
    }

    /// The line under the title.
    pub fn line(self) -> &'static str {
        match self {
            Step::Look => "Click a theme, and the whole window wears it.",
            Step::Basics => "Three things are all there is to know.",
            Step::Agent => "The agent Trunkr starts unless you pick another.",
            Step::Away => "Agents take their time. You need not watch them.",
            Step::Account => "An account brings your setup along. Trunkr works without one.",
            Step::Project => "With a folder, or without one.",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn next(self) -> Option<Step> {
        Step::ALL.get(self.index() + 1).copied()
    }

    pub fn back(self) -> Option<Step> {
        self.index().checked_sub(1).map(|at| Step::ALL[at])
    }
}

/// The step a start comes up with, by the config's `ui`: the first one on a new computer (`fresh`:
/// there was no config), the one it was left at when the app was closed in the middle, else none.
pub fn at_launch(ui: &Value, fresh: bool) -> Option<Step> {
    match ui.get(KEY) {
        None => fresh.then_some(Step::Look),
        Some(kept) => Step::ALL.into_iter().find(|step| kept.as_str() == Some(step.id())),
    }
}

/// A place in the window the tour shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    Projects,
    NewTab,
    Panel,
    Search,
    Bell,
    Account,
}

impl Sight {
    /// In the order they come.
    pub const ALL: [Sight; 6] =
        [Sight::Projects, Sight::NewTab, Sight::Panel, Sight::Search, Sight::Bell, Sight::Account];

    pub fn title(self) -> &'static str {
        match self {
            Sight::Projects => "Your projects",
            Sight::NewTab => "Terminals and agents",
            Sight::Panel => "Files, Git and memory",
            Sight::Search => "Find anything",
            Sight::Bell => "Who needs you",
            Sight::Account => "Account and settings",
        }
    }

    /// The key that does what the place is for.
    pub fn key(self) -> Action {
        match self {
            Sight::Projects => Action::Sidebar,
            Sight::NewTab => Action::NewTab,
            Sight::Panel => Action::SidePanel,
            Sight::Search => Action::Launcher,
            Sight::Bell => Action::NextWaiting,
            Sight::Account => Action::Settings,
        }
    }

    /// One or two short sentences: the card has room for three lines.
    pub fn text(self) -> &'static str {
        match self {
            Sight::Projects => "Each with its branches and open tabs. A click goes there.",
            Sight::NewTab => "The plus opens a terminal. The arrow starts an agent or a browser.",
            Sight::Panel => "This button shows and hides them beside your panes.",
            Sight::Search => {
                "Projects, files, agents, settings and every command, by a few letters."
            }
            Sight::Bell => "Agents that wait for you are counted here. A click opens the list.",
            Sight::Account => "Your account, Settings and help. The first steps are in there too.",
        }
    }
}

/// The room between what a card is about and the card.
const GAP: f32 = 12.0;
/// How far a card stays from the window's edges.
const EDGE: f32 = 8.0;

/// The top-left corner of a `w` x `h` card about `target` in a `vw` x `vh` window: beside a tall
/// target, under or over a flat one, on the first side with room for all of it. With room nowhere it
/// lies over the target, whole in the window.
pub fn card_at(target: Rect, (w, h): (f32, f32), (vw, vh): (f32, f32)) -> (f32, f32) {
    let right = (target.x + target.w + GAP, target.y);
    let left = (target.x - GAP - w, target.y);
    let under = (target.x, target.y + target.h + GAP);
    let over = (target.x, target.y - GAP - h);
    let across = |(x, _): (f32, f32)| x >= EDGE && x + w <= vw - EDGE;
    let along = |(_, y): (f32, f32)| y >= EDGE && y + h <= vh - EDGE;
    let beside = [right, left].into_iter().find(|at| across(*at));
    let stacked = [under, over].into_iter().find(|at| along(*at));
    let at = if target.h > h { beside.or(stacked) } else { stacked.or(beside) };
    let (x, y) = at.unwrap_or((target.x, target.y));
    let inside = |at: f32, size: f32, room: f32| at.min(room - EDGE - size).max(EDGE);
    (inside(x, w, vw), inside(y, h, vh))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_new_computer_starts_with_the_first_step() {
        assert_eq!(at_launch(&Value::Null, true), Some(Step::Look));
        assert_eq!(at_launch(&json!({}), true), Some(Step::Look));
        // An update, or a config taken over.
        assert_eq!(at_launch(&json!({"lastSeenVersion": "0.71.0"}), false), None);
    }

    #[test]
    fn it_goes_on_where_it_was_left_until_it_is_done() {
        for step in Step::ALL {
            assert_eq!(at_launch(&json!({KEY: step.id()}), false), Some(step));
        }
        for kept in [json!(DONE), json!("a later step"), json!(3), Value::Null] {
            assert_eq!(at_launch(&json!({KEY: kept}), true), None);
        }
    }

    #[test]
    fn the_steps_follow_each_other() {
        let mut step = Step::Look;
        let mut seen = vec![step];
        while let Some(next) = step.next() {
            assert_eq!(next.back(), Some(step));
            step = next;
            seen.push(step);
        }
        assert_eq!(seen, Step::ALL);
        assert_eq!(Step::Look.back(), None);
    }

    #[test]
    fn a_card_lies_beside_its_target_and_whole_in_the_window() {
        let (card, window) = ((300.0, 150.0), (1200.0, 800.0));
        let rect = |x, y, w, h| Rect { x, y, w, h };
        // The sidebar: right of it, level with its top.
        assert_eq!(card_at(rect(8.0, 44.0, 288.0, 748.0), card, window), (308.0, 44.0));
        // A tall one at the right edge: left of it.
        assert_eq!(card_at(rect(852.0, 44.0, 340.0, 748.0), card, window), (540.0, 44.0));
        // A button in the title bar: under it, and not over the window's edge.
        assert_eq!(card_at(rect(1100.0, 6.0, 28.0, 28.0), card, window), (892.0, 46.0));
        // One at the window's foot: over it.
        assert_eq!(card_at(rect(16.0, 744.0, 272.0, 48.0), card, window), (16.0, 582.0));
        // No room on any side: still all of it in the window.
        assert_eq!(card_at(rect(0.0, 0.0, 400.0, 300.0), card, (400.0, 300.0)), (8.0, 8.0));
    }
}
