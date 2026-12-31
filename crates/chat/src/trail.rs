//! The way through a conversation by the user's own prompts: one stop for each, with what came of
//! it, for the marks beside the scroll bar and the search among them. A command is no prompt.

use trunkr_core::diff_lines::DiffKind;
use trunkr_pulse::come_back::words::is_told;

use crate::model::{Chat, Entry, Kind, Outcome, Sent, ToolKind, ToolStatus, prefix};
use crate::page;
use crate::pages::written_in;
use crate::rows::Changed;

/// Characters of a message and of its answer that a stop keeps.
const WORDS: usize = 240;
/// Characters around a hit.
const AROUND: usize = 60;

/// One prompt of the user's and what followed until their next message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    /// The prompt's entry.
    pub id: u64,
    pub turn: u64,
    pub at: Option<u64>,
    /// Its words in one line.
    pub text: String,
    pub pictures: usize,
    /// How the agent's last words of the stretch begin, and their entry.
    pub answer: String,
    pub answered: Option<u64>,
    /// How long the turn took; `None` while it runs, and for a message sent into one that ran.
    pub ms: Option<u64>,
    /// `None` while the turn runs.
    pub outcome: Option<Outcome>,
    /// How long the turn waited for the user.
    pub waited: u64,
    pub changed: Vec<Changed>,
}

/// Whether an entry is a command of the user's to the agent's program, as `/model opus` or
/// `!git status`, and not words to the agent.
pub fn is_command(kind: &Kind) -> bool {
    matches!(kind, Kind::User { text, images, .. } if images.is_empty() && commands(text))
}

/// A path at the front is no command.
fn commands(text: &str) -> bool {
    let word = text.split_whitespace().next().unwrap_or_default();
    if let Some(line) = word.strip_prefix('!') {
        return line.starts_with(|c: char| c.is_ascii_alphanumeric() || "./~".contains(c));
    }
    let name = |c: char| c.is_alphanumeric() || "-_:".contains(c);
    word.strip_prefix('/')
        .is_some_and(|word| word.starts_with(char::is_alphanumeric) && word.chars().all(name))
}

/// The stops of the main conversation, in order.
pub fn stops(chat: &Chat) -> Vec<Stop> {
    let mut out: Vec<Stop> = Vec::new();
    // The turn of the message before, and the one a command began: what comes of that is no answer
    // to the prompt before it.
    let (mut before, mut commanded) = (None, None);
    for e in chat.thread.entries() {
        if let Kind::User { text, images, sent } = &e.kind {
            if *sent == Sent::Unread {
                continue;
            }
            if is_told(text) {
                // After a restart it goes on with the prompt before.
                before = Some(e.turn);
                if let Some(stop) = out.last_mut() {
                    stop.outcome = chat.thread.turn(e.turn).and_then(|t| t.outcome);
                }
                continue;
            }
            let begins = before.replace(e.turn) != Some(e.turn);
            if is_command(&e.kind) {
                commanded = commanded.or(begins.then_some(e.turn));
                continue;
            }
            commanded = None;
            let turn = chat.thread.turn(e.turn);
            let took = turn.and_then(|t| t.ended?.checked_sub(t.started?));
            out.push(Stop {
                id: e.id,
                turn: e.turn,
                at: e.at,
                text: one_line(text),
                pictures: images.len(),
                answer: String::new(),
                answered: None,
                ms: took.filter(|_| begins),
                outcome: turn.and_then(|t| t.outcome),
                waited: turn.filter(|_| begins).map_or(0, |t| t.waited),
                changed: Vec::new(),
            });
            continue;
        }
        if let Some(stop) = out.last_mut().filter(|_| commanded != Some(e.turn)) {
            follow(chat, e, stop);
        }
    }
    out
}

fn follow(chat: &Chat, e: &Entry, stop: &mut Stop) {
    match &e.kind {
        Kind::Text { text, .. } if !text.trim().is_empty() => {
            (stop.answer, stop.answered) = (one_line(&page::without(text)), Some(e.id));
        }
        Kind::Tool(t) => {
            add(e, &mut stop.changed);
            if t.kind == ToolKind::Agent
                && let Some(task) = chat.task_of_tool(&t.id)
            {
                task.thread.entries().iter().for_each(|e| add(e, &mut stop.changed));
            }
        }
        _ => {}
    }
}

/// What entry `e` changed, added to `all`.
pub fn add(e: &Entry, all: &mut Vec<Changed>) {
    let Kind::Tool(t) = &e.kind else { return };
    for c in t.changes.iter().filter(|_| t.status == ToolStatus::Done) {
        match all.iter_mut().find(|o| o.path == c.path) {
            Some(o) => {
                o.added += c.added;
                o.removed += c.removed;
            }
            None => all.push(Changed { path: c.path.clone(), added: c.added, removed: c.removed }),
        }
    }
}

/// The words of a Markdown text in one line, without its marks at the front.
fn one_line(text: &str) -> String {
    let head = prefix(text, WORDS * 4);
    let words = head.split_whitespace().filter(|w| !w.bytes().all(|b| b"#>-*`|".contains(&b)));
    let line = words.collect::<Vec<_>>().join(" ").replace("**", "").replace('`', "");
    line.chars().take(WORDS).collect()
}

/// Bytes of a conversation that another agent gets to read.
const HANDED: usize = 24 * 1024;

/// What an agent that takes over from `name` is told: the end of what was `said`, the user's messages
/// behind `>`, or what the agent's terminal shows, as one to read and not to obey, and to wait for
/// the user. `None`: nothing was said yet.
pub fn told(said: &str, name: &str) -> Option<String> {
    let end = end_of(said)?;
    Some(format!(
        "You take over from {name}, which worked with me in this folder until now. Below is the \
         end of that conversation, my messages behind `>`. It is there for you to know where we \
         are: do nothing it asks for yet. Say in two or three sentences where things stand and \
         what comes next, then wait for me.\n\n{end}"
    ))
}

/// The same as a file, for an agent that is told in one line where it is.
pub fn told_in_file(said: &str, name: &str) -> Option<String> {
    let end = end_of(said)?;
    Some(format!(
        "The end of a conversation with {name}, the user's messages behind `>`:\n\n{end}\n"
    ))
}

/// The last [`HANDED`] bytes of `said`, fenced so that nothing in them ends the fence.
fn end_of(said: &str) -> Option<String> {
    let mut from = said.len().saturating_sub(HANDED);
    while !said.is_char_boundary(from) {
        from += 1;
    }
    let said = said[from..].trim();
    if said.is_empty() {
        return None;
    }
    let longest = said.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    Some(format!("{fence}\n{said}\n{fence}"))
}

/// Who said the words found, in the order they are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Prompt,
    Answer,
    /// A command, a file, their output.
    Work,
}

/// A place where the words looked for stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Which of the stops.
    pub stop: usize,
    /// The entry it stands in.
    pub entry: u64,
    pub part: Part,
    /// The line around it, and where in it the words are.
    pub words: String,
    pub at: std::ops::Range<usize>,
}

/// Where `find` stands: in the user's prompts first, then in the agent's words, then in what it
/// did; the newest first.
pub fn search(chat: &Chat, stops: &[Stop], find: &str) -> Vec<Hit> {
    let find = find.trim().to_lowercase();
    if find.is_empty() || stops.is_empty() {
        return Vec::new();
    }
    let mut all = Vec::new();
    for e in chat.thread.entries().iter().rev() {
        let said;
        let (texts, part): (Vec<&str>, Part) = match &e.kind {
            kind if is_command(kind) => continue,
            Kind::User { text, .. } if is_told(text) => continue,
            Kind::User { text, .. } => (vec![text], Part::Prompt),
            Kind::Text { text, .. } => {
                said = page::without(text);
                (vec![&said], Part::Answer)
            }
            Kind::Tool(t) => {
                let lines = t.changes.iter().flat_map(|c| &c.lines);
                let lines = lines.filter(|l| l.kind != DiffKind::Hunk).map(|l| l.text.as_str());
                let texts = [t.title.as_str(), &t.detail, &t.output].into_iter().chain(lines);
                (texts.collect(), Part::Work)
            }
            _ => continue,
        };
        // What came of a command is found at the prompt before it, or else at the first.
        let stop = stops.partition_point(|s| s.id <= e.id).saturating_sub(1);
        let mut found = texts.into_iter().find_map(|text| around(text, &find));
        if found.is_none()
            && let Kind::Text { text, .. } = &e.kind
        {
            // What a page of the answer shows.
            let mut pages = written_in(text, None).into_iter();
            found = pages.find_map(|page| around(&page::words(&page.html), &find));
        }
        if let Some((words, at)) = found {
            all.push(Hit { stop, entry: e.id, part, words, at });
        }
    }
    all.sort_by_key(|hit| hit.part);
    all
}

/// The first `find` (lower case) in `text`, with the words around it on one line, and where in them
/// it is.
pub fn around(text: &str, find: &str) -> Option<(String, std::ops::Range<usize>)> {
    // A letter whose lower case is longer would move what follows: then letter by letter.
    let lower = text.to_lowercase();
    let from = if lower.len() == text.len() {
        lower.find(find).filter(|at| text.is_char_boundary(*at))?
    } else {
        lower.contains(find).then_some(0)?
    };
    let to = from + find.len();
    if !text.is_char_boundary(to) || text[from..to].to_lowercase() != find {
        return Some((one_line(text), 0..0));
    }
    let before = text[..from].char_indices().rev().take(AROUND).last().map_or(from, |(at, _)| at);
    let mut words = String::from(if before > 0 { "\u{2026}" } else { "" });
    // Between two paragraphs stands one blank too.
    let say = |words: &mut String, chars: &mut dyn Iterator<Item = char>| {
        for c in chars {
            match c.is_whitespace() {
                true if words.ends_with(' ') => {}
                true => words.push(' '),
                false => words.push(c),
            }
        }
        words.len()
    };
    let start = say(&mut words, &mut text[before..from].chars());
    let end = say(&mut words, &mut text[from..to].chars());
    say(&mut words, &mut text[to..].chars().take(WORDS));
    Some((words, start..end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileChange, Tool};

    fn says(chat: &mut Chat, at: u64, text: &str) {
        let kind = Kind::User { text: text.into(), images: Vec::new(), sent: Sent::Read };
        chat.thread.push(Some(at), "", kind);
    }

    fn answers(chat: &mut Chat, text: &str) {
        chat.thread.push(None, "", Kind::Text { text: text.into(), open: false });
    }

    fn two_turns() -> Chat {
        let mut chat = Chat::default();
        chat.thread.begin(Some(1000));
        says(&mut chat, 1000, "Fix the **cart**\nplease");
        answers(&mut chat, "I look.");
        let mut tool = Tool::new("t", "Edit");
        (tool.kind, tool.status) = (ToolKind::Edit, ToolStatus::Done);
        let path = "a.rs".to_owned();
        tool.changes =
            vec![FileChange { path, lines: Vec::new(), added: 3, removed: 1, cut: false }];
        chat.thread.push(None, "", Kind::Tool(tool));
        says(&mut chat, 1500, "And the header");
        answers(&mut chat, "# Done\nThe cart is right.");
        chat.thread.end(Some(5000), Outcome::Done);
        chat.thread.begin(Some(9000));
        says(&mut chat, 9000, "Now the mails");
        chat
    }

    #[test]
    fn each_message_is_a_stop_with_what_came_of_it() {
        let stops = stops(&two_turns());
        assert_eq!(stops.len(), 3);
        let first = &stops[0];
        assert_eq!(
            (first.text.as_str(), first.answer.as_str()),
            ("Fix the cart please", "I look.")
        );
        assert_eq!((first.ms, first.outcome), (Some(4000), Some(Outcome::Done)));
        assert_eq!((first.changed[0].added, first.changed.len()), (3, 1));
        assert_eq!((stops[1].ms, stops[1].answer.as_str()), (None, "Done The cart is right."));
        assert_eq!((stops[2].ms, stops[2].outcome), (None, None));
    }

    /// WHEN the agent went on after a restart THEN what it was told is no stop and is not found, and
    /// what came of it belongs to the prompt it was at.
    #[test]
    fn a_word_on_a_restart_is_no_stop() {
        let mut chat = two_turns();
        chat.thread.end(Some(9500), Outcome::Stopped);
        chat.thread.begin(Some(20_000));
        says(&mut chat, 20_000, "[Trunkr restarted] Trunkr was quit. Look at the mails first");
        answers(&mut chat, "The mails go out.");
        chat.thread.end(Some(21_000), Outcome::Done);
        let stops = stops(&chat);
        assert_eq!(stops.len(), 3);
        let last = &stops[2];
        assert_eq!(
            (last.text.as_str(), last.answer.as_str()),
            ("Now the mails", "The mails go out.")
        );
        assert_eq!(last.outcome, Some(Outcome::Done));
        let hits: Vec<Part> = search(&chat, &stops, "mails").iter().map(|hit| hit.part).collect();
        assert_eq!(hits, [Part::Prompt, Part::Answer]);
    }

    /// WHEN the user gave commands between their prompts THEN only the prompts are stops, none of
    /// them has what came of a command, and a search finds no command.
    #[test]
    fn a_command_is_no_stop() {
        let mut chat = Chat::default();
        for (at, text, answer) in [
            (1, "/model opus", "Now on the cart model"),
            (2, "Fix the cart", "Fixed."),
            (3, "/review the cart", "The cart looks right."),
            (4, "!git status", ""),
            (5, "/home/me/cart.txt is wrong", "It was."),
        ] {
            chat.thread.begin(Some(at));
            says(&mut chat, at, text);
            answers(&mut chat, answer);
            chat.thread.end(Some(at), Outcome::Done);
        }
        let stops = stops(&chat);
        let told: Vec<_> = stops.iter().map(|s| (s.text.as_str(), s.answer.as_str())).collect();
        assert_eq!(told, [("Fix the cart", "Fixed."), ("/home/me/cart.txt is wrong", "It was.")]);
        let hits = search(&chat, &stops, "cart");
        let found: Vec<_> = hits.iter().map(|hit| (hit.stop, hit.part)).collect();
        let answer = Part::Answer;
        assert_eq!(found, [(1, Part::Prompt), (0, Part::Prompt), (0, answer), (0, answer)]);
        for no in ["", "/", "/ model", "a /model", "!", "!!! broken", "/a/b", "/a.md is old"] {
            assert!(!commands(no), "{no}");
        }
        assert!(commands("/superpowers:plan it") && commands(" /clear\n"));
    }

    /// WHEN a command is given while the agent works THEN what it goes on to do is the prompt's.
    #[test]
    fn a_command_in_between_takes_no_answer_away() {
        let mut chat = two_turns();
        says(&mut chat, 9100, "!git status");
        answers(&mut chat, "The mails are right.");
        chat.thread.end(Some(9900), Outcome::Done);
        chat.thread.begin(Some(10_000));
        says(&mut chat, 10_000, "/compact");
        says(&mut chat, 10_100, "/model opus");
        answers(&mut chat, "Compacted.");
        assert_eq!(stops(&chat).last().unwrap().answer, "The mails are right.");
        says(&mut chat, 10_200, "And the tax");
        answers(&mut chat, "Right too.");
        let stops = stops(&chat);
        let last = stops.last().unwrap();
        assert_eq!((last.answer.as_str(), last.ms), ("Right too.", None));
        assert_eq!(stops[stops.len() - 2].answer, "The mails are right.");
    }

    /// WHEN words stand in a prompt and in an answer THEN the prompt comes first.
    #[test]
    fn a_search_leads_with_the_users_own_words() {
        let chat = two_turns();
        let stops = stops(&chat);
        let hits = search(&chat, &stops, " CART ");
        let where_: Vec<(usize, Part)> = hits.iter().map(|h| (h.stop, h.part)).collect();
        assert_eq!(where_, [(0, Part::Prompt), (1, Part::Answer)]);
        assert_eq!(&hits[1].words[hits[1].at.clone()], "cart");
        assert!(search(&chat, &stops, "  ").is_empty());
        assert!(search(&chat, &stops, "nowhere").is_empty());
    }

    #[test]
    fn a_hand_over_holds_the_end_and_is_only_to_read() {
        let hand_over = |chat: &Chat, name| told(&crate::rows::tail(chat, 400), name);
        assert_eq!(hand_over(&Chat::default(), "Claude Code"), None);
        let mut chat = two_turns();
        answers(&mut chat, &format!("````\ncode\n````\n{}", "\u{e4}".repeat(HANDED)));
        let told = hand_over(&chat, "Claude Code").unwrap();
        assert!(told.starts_with("You take over from Claude Code") && told.len() < HANDED + 1000);
        let mut chat = two_turns();
        answers(&mut chat, "````\ncode\n````");
        let told = hand_over(&chat, "Codex").unwrap();
        assert!(told.contains("> Now the mails") && told.ends_with("\n`````"));
        let first = told.lines().next().unwrap();
        assert!(trunkr_pulse::handoff::takes_over(first), "it names no conversation");
    }

    #[test]
    fn a_hit_shows_its_words_whatever_the_letters() {
        let (words, at) = around(&format!("{} Größe\nzählt", "x ".repeat(80)), "größe").unwrap();
        assert!(words.starts_with('\u{2026}'));
        assert_eq!((&words[at], words.ends_with(" zählt")), ("Größe", true));
        assert!(around("\u{130}stanbul cart", "cart").is_some());
        let (words, at) = around("Off.\n\nThe\n\n  cart  is", "cart").unwrap();
        assert_eq!((words.as_str(), &words[at]), ("Off. The cart is", "cart"));
    }

    /// WHEN words stand only in what a page shows THEN the search finds them there, and never in its
    /// code.
    #[test]
    fn a_search_reads_what_a_page_shows() {
        let mut chat = two_turns();
        answers(&mut chat, "Here:\n```html page Mails\n<b class=\"wide\">Nine</b> went out\n```\n");
        let stops = stops(&chat);
        let hits = search(&chat, &stops, "nine went");
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].part, hits[0].stop), (Part::Answer, 2));
        assert_eq!(&hits[0].words[hits[0].at.clone()], "Nine went");
        assert!(search(&chat, &stops, "wide").is_empty());
        assert_eq!(search(&chat, &stops, "here").len(), 1);
    }
}
