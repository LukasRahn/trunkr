//! What the output says beside its text: where the links lead that a program names itself (OSC 8),
//! where a shell's prompts begin and which of their commands failed (OSC 133). alacritty has one
//! place on a cell that moves with it through every scroll and reflow, its link: a cell keeps a
//! short word of ours there ([`Notes::link`], [`Notes::prompt`]), and what the word stands for is
//! here, bounded. A program's own words never get there (`trunkr_pulse::scan` leaves them out), so
//! it can neither pose as another link nor grow the cells.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Cell;
use trunkr_pulse::scan::Note;

use crate::marks::NO_LINK;

/// The addresses kept, the newest: each is at most 2.6 KB.
const MAX_LINKS: usize = 4096;
/// The failed commands kept, the newest.
const MAX_FAILED: usize = 4096;
/// How far into a row its prompt may begin: a shell begins it at the row's start, or right behind
/// what a program left there.
const PROMPT_COLS: usize = 8;

/// What a cell's word stands for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Tag {
    /// Part of a link a program named: its number, and its address.
    Link(u64, Arc<str>),
    /// The first character of a prompt: whether its command failed.
    Prompt { failed: bool },
}

#[derive(Default)]
pub(crate) struct Notes {
    links: VecDeque<(u64, Arc<str>)>,
    ids: HashMap<Arc<str>, u64>,
    next: u64,
    /// The last prompt's number.
    prompts: u64,
    failed: VecDeque<u64>,
    failed_set: HashSet<u64>,
    /// Whether the last command failed, until somebody asked.
    ended: Option<bool>,
}

impl Notes {
    /// Whether the last command failed; `None` where the shell said nothing since the last call.
    pub(crate) fn take_ended(&mut self) -> Option<bool> {
        self.ended.take()
    }

    /// What the parser is to get before the end of the OSC that said `note`, onto `out`. Whether
    /// the word it opens is for the next character alone.
    pub(crate) fn take(&mut self, note: &Note, out: &mut Vec<u8>) -> Option<bool> {
        match note {
            // The OSC's `8` is there already.
            Note::Link(None) => out.extend_from_slice(b";;"),
            Note::Link(Some(url)) => {
                let id = self.link(url);
                out.extend_from_slice(format!(";;l{id}").as_bytes());
            }
            Note::Prompt => {
                self.prompts += 1;
                // Behind the mark itself, which this BEL ends: its own end then ends the word.
                out.extend_from_slice(format!("\x07\x1b]8;;p{}", self.prompts).as_bytes());
                return Some(true);
            }
            Note::Done(code) => {
                self.ended = code.map(|code| code != 0);
                if self.ended == Some(true) && self.prompts > 0 {
                    self.fail(self.prompts);
                }
                return None;
            }
        }
        Some(false)
    }

    /// The number of `url`, a new one if it is new.
    fn link(&mut self, url: &str) -> u64 {
        if let Some(id) = self.ids.get(url) {
            return *id;
        }
        self.next += 1;
        let (id, url) = (self.next, Arc::<str>::from(url));
        self.ids.insert(url.clone(), id);
        self.links.push_back((id, url));
        if self.links.len() > MAX_LINKS
            && let Some((_, old)) = self.links.pop_front()
        {
            self.ids.remove(&old);
        }
        id
    }

    fn fail(&mut self, prompt: u64) {
        if self.failed_set.insert(prompt) {
            self.failed.push_back(prompt);
        }
        if self.failed.len() > MAX_FAILED
            && let Some(old) = self.failed.pop_front()
        {
            self.failed_set.remove(&old);
        }
    }

    /// What `cell`'s word stands for; `None` without one, and for a link forgotten since.
    pub(crate) fn of(&self, cell: &Cell) -> Option<Tag> {
        let link = cell.hyperlink()?;
        let word = link.uri();
        if let Some(n) = prompt(word) {
            return Some(Tag::Prompt { failed: self.failed_set.contains(&n) });
        }
        let id = word.strip_prefix('l')?.parse().ok()?;
        // In the order they came.
        let at = self.links.binary_search_by_key(&id, |(id, _)| *id).ok()?;
        Some(Tag::Link(id, self.links[at].1.clone()))
    }
}

/// The number in a prompt's word.
fn prompt(word: &str) -> Option<u64> {
    word.strip_prefix('p')?.parse().ok()
}

/// The prompt that begins in row `line`, and whether its command failed.
pub(crate) fn prompt_in<T: EventListener>(
    term: &Term<T>,
    notes: &Notes,
    line: Line,
) -> Option<bool> {
    let row = &term.grid()[line];
    (0..term.columns().min(PROMPT_COLS)).find_map(|col| match notes.of(&row[Column(col)])? {
        Tag::Prompt { failed } => Some(failed),
        Tag::Link(..) => None,
    })
}

/// How many bytes of addresses and marks a first paint may have: a screen full of long links must
/// not make an attach slow.
const PAINT_MAX: usize = 1 << 20;

/// The notes of a first paint (`crate::paint`), written as the program said them.
pub(crate) struct Painted<'a> {
    notes: &'a Notes,
    /// The link open for the cells to come.
    open: Option<u64>,
    left: usize,
}

impl<'a> Painted<'a> {
    pub(crate) fn new(notes: &'a Notes) -> Self {
        Self { notes, open: None, left: PAINT_MAX }
    }

    /// Before `cell` is written. Whether [`Self::after`] is to follow it.
    pub(crate) fn before(&mut self, out: &mut Vec<u8>, cell: &Cell) -> Option<bool> {
        let tag = self.notes.of(cell).filter(|_| self.left > 0);
        let from = out.len();
        let prompt = match tag {
            Some(Tag::Link(id, url)) => {
                if self.open != Some(id) {
                    out.extend_from_slice(b"\x1b]8;;");
                    out.extend_from_slice(url.as_bytes());
                    out.push(0x07);
                    self.open = Some(id);
                }
                None
            }
            Some(Tag::Prompt { failed }) => {
                self.end(out);
                out.extend_from_slice(b"\x1b]133;A\x07");
                Some(failed)
            }
            None => {
                self.end(out);
                None
            }
        };
        self.left = self.left.saturating_sub(out.len() - from);
        prompt
    }

    /// Behind a prompt's first character: how its command ended.
    pub(crate) fn after(out: &mut Vec<u8>, failed: bool) {
        if failed {
            out.extend_from_slice(b"\x1b]133;D;1\x07");
        }
    }

    /// Ends the link that is open.
    pub(crate) fn end(&mut self, out: &mut Vec<u8>) {
        if self.open.take().is_some() {
            out.extend_from_slice(NO_LINK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(notes: &mut Notes, note: Note) -> String {
        let mut out = Vec::new();
        notes.take(&note, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn cell(word: &str) -> Cell {
        let mut cell = Cell::default();
        cell.set_hyperlink(Some(alacritty_terminal::term::cell::Hyperlink::new(
            None::<String>,
            word.to_owned(),
        )));
        cell
    }

    #[test]
    fn a_link_keeps_its_number_and_the_oldest_go() {
        let mut notes = Notes::default();
        let link = |n: usize| Note::Link(Some(format!("https://x.test/{n}")));
        assert_eq!(word(&mut notes, link(0)), ";;l1");
        assert_eq!(word(&mut notes, link(1)), ";;l2");
        assert_eq!(word(&mut notes, link(0)), ";;l1");
        assert_eq!(notes.of(&cell("l2")), Some(Tag::Link(2, "https://x.test/1".into())));
        for n in 2..MAX_LINKS + 1 {
            word(&mut notes, link(n));
        }
        assert_eq!(notes.of(&cell("l1")), None, "forgotten");
        assert!(notes.of(&cell("l2")).is_some());
        assert_eq!((notes.links.len(), notes.ids.len()), (MAX_LINKS, MAX_LINKS));
        for odd in ["https://x.test", "l", "p", "lx", "l99999", ""] {
            assert_eq!(notes.of(&cell(odd)), None, "{odd}");
        }
    }

    #[test]
    fn a_commands_end_is_its_prompts() {
        let mut notes = Notes::default();
        // One from before the first prompt is nobody's.
        assert_eq!(word(&mut notes, Note::Done(Some(1))), "");
        for code in [Some(0), Some(1), None, Some(-7)] {
            word(&mut notes, Note::Prompt);
            word(&mut notes, Note::Done(code));
        }
        let failed =
            |n: u64| notes.of(&cell(&format!("p{n}"))) == Some(Tag::Prompt { failed: true });
        assert_eq!([1, 2, 3, 4].map(failed), [false, true, false, true]);
    }
}
