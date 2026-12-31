//! Finding a text in the files of a folder: what a hit is, how much of it is kept, and the search of
//! a folder on this disk, for where git does not do it.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use crate::file_find::Names;
use crate::file_walk::Until;
use crate::find_text::matches;
use crate::sftp::visible_name;

/// What is looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needle {
    pub text: String,
    /// "Fit" is not "fit".
    pub case: bool,
}

impl Needle {
    /// Fewer letters than this stand in every file.
    pub const LEAST: usize = 2;

    /// `None`: too short to say anything.
    pub fn new(text: &str, case: bool) -> Option<Needle> {
        let text = text.trim_matches(['\r', '\n']);
        let long =
            text.trim().chars().count() >= Needle::LEAST && !text.contains(['\r', '\n', '\0']);
        long.then(|| Needle { text: text.to_owned(), case })
    }

    /// Where it stands in `text`.
    pub fn at(&self, text: &str) -> Vec<Range<usize>> {
        match self.case {
            true => text.match_indices(&self.text).map(|(at, m)| at..at + m.len()).collect(),
            false => matches(text, &self.text),
        }
    }
}

/// What is `marked`, as something to look for: a few words on one line, and nothing for more.
pub fn few_words(marked: &str) -> Option<&str> {
    let few = !marked.trim().is_empty() && marked.len() <= 200 && !marked.contains(['\r', '\n']);
    few.then_some(marked)
}

/// How much is kept.
pub const MOST_FILES: usize = 1000;
pub const MOST_LINES: usize = 5000;
/// Of one file. git is asked for no more of it.
pub const MOST_IN_FILE: usize = 200;
/// What of a line is kept, and how much of that may stand before what was found.
const SHOWN: usize = 240;
const BEFORE: usize = 14;
/// So much of a line shows at least, where it has it: a short one keeps its beginning.
const LEAST: usize = 32;

/// A line that has it, as it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// From 1.
    pub number: u32,
    /// Without the blanks before it, and of a long one the part round what was found.
    pub text: String,
    /// Where in `text` it stands.
    pub marks: Vec<Range<usize>>,
}

impl Line {
    pub fn new(number: u32, raw: &str, needle: &Needle) -> Line {
        let raw = raw.trim_end_matches('\r');
        let first = needle.at(raw).first().map_or(0, |at| at.start);
        let blanks = raw.len() - raw.trim_start().len();
        // Blanks that were looked for are no margin.
        let from = blanks.min(first);
        let before = raw[from..first].chars().count();
        let last = |text: &str, count: usize| {
            text.char_indices().rev().nth(count - 1).map_or(from, |(at, _)| at.max(from))
        };
        let cut = last(&raw[..first], BEFORE).min(last(raw.trim_end(), LEAST));
        let from = if before > BEFORE && cut > from {
            // At a word's begin, where one is near.
            let word = raw[cut..first].find(char::is_whitespace).map(|at| cut + at + 1);
            let from = word.filter(|&word| word < first).unwrap_or(cut);
            // Not at the blanks of a table's column.
            first - raw[from..first].trim_start().len()
        } else {
            from
        };
        let rest = &raw[from..];
        let end = rest.char_indices().nth(SHOWN).map_or(rest.len(), |(at, _)| at);
        let mut text = visible_name(&rest[..end].replace('\t', "  "));
        if from > blanks {
            text.insert(0, '\u{2026}');
        }
        if end < rest.len() {
            text.push('\u{2026}');
        }
        let marks = needle.at(&text);
        Line { number, text, marks }
    }
}

/// A file that has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFile {
    /// From the folder that was searched, `/` between the parts.
    pub path: String,
    pub lines: Vec<Line>,
    /// It has more lines than those.
    pub more: bool,
}

/// What a search found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub files: Vec<InFile>,
    /// Not every file was looked at, or there is more than is kept.
    pub cut: bool,
}

impl Found {
    pub fn lines(&self) -> usize {
        self.files.iter().map(|file| file.lines.len()).sum()
    }

    /// Takes in the next line that has it; those of one file come one after another. `false`: there
    /// are enough.
    pub fn take(&mut self, path: &str, line: Line, lines: &mut usize) -> bool {
        let same = self.files.last().is_some_and(|file| file.path == path);
        if *lines >= MOST_LINES || !same && self.files.len() >= MOST_FILES {
            self.cut = true;
            return false;
        }
        if !same {
            self.files.push(InFile { path: path.to_owned(), lines: Vec::new(), more: false });
        }
        let Some(file) = self.files.last_mut() else { return false };
        *lines += 1;
        file.lines.push(line);
        file.more = file.lines.len() >= MOST_IN_FILE;
        true
    }

    /// What of it answers `needle` too: while more is typed, until the new search is done.
    pub fn narrowed(&self, needle: &Needle) -> Found {
        let of = |file: &InFile| {
            let has = |line: &Line| {
                let marks = needle.at(&line.text);
                (!marks.is_empty()).then(|| Line { marks, ..line.clone() })
            };
            let lines: Vec<Line> = file.lines.iter().filter_map(has).collect();
            (!lines.is_empty()).then(|| InFile { path: file.path.clone(), lines, more: file.more })
        };
        Found { files: self.files.iter().filter_map(of).collect(), cut: self.cut }
    }
}

/// The lines of the file `bytes` that have `needle`; none for one that is no text.
pub fn in_text(bytes: &[u8], needle: &Needle) -> Vec<Line> {
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(bytes);
    let has = |(at, raw): (usize, &str)| {
        (!needle.at(raw).is_empty()).then(|| Line::new(at as u32 + 1, raw, needle))
    };
    text.split('\n').enumerate().filter_map(has).take(MOST_IN_FILE).collect()
}

/// A larger file is no text anyone reads, but data.
const LARGEST: u64 = 1 << 20;
/// How many files are read at a time.
const AT_ONCE: usize = 4;

/// The lines of the files `names` of `folder` that have `needle`, by their paths, as git has them. At
/// most `until.most` files are read, the first names first.
pub fn in_folder(folder: &Path, names: &Names, needle: &Needle, until: &Until) -> Found {
    let ends = Instant::now() + until.time;
    let (next, lines) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let hits = Mutex::new(Vec::new());
    let paths: Vec<&str> = names.paths().take(until.most).collect();
    // A thread's part: `false` where it ended before all were read.
    let look = || {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = paths.get(at) else { return true };
            let enough = lines.load(Ordering::Relaxed) >= MOST_LINES;
            if enough || (until.stop)() || Instant::now() >= ends {
                return false;
            }
            let Some(bytes) = read(&folder.join(path)) else { continue };
            let found = in_text(&bytes, needle);
            if !found.is_empty() {
                lines.fetch_add(found.len(), Ordering::Relaxed);
                hits.lock().unwrap_or_else(PoisonError::into_inner).push((at, found));
            }
        }
    };
    let whole = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..AT_ONCE).map(|_| scope.spawn(look)).collect();
        // Every one is waited for.
        let ended: Vec<bool> = threads.into_iter().map(|one| one.join().unwrap_or(false)).collect();
        ended.into_iter().all(|whole| whole)
    });
    let mut hits = hits.into_inner().unwrap_or_else(PoisonError::into_inner);
    hits.sort_unstable_by_key(|(at, _)| paths[*at]);
    let cut = !whole || names.cut || names.len() > until.most;
    let (mut found, mut lines) = (Found { cut, ..Found::default() }, 0);
    for (at, of) in hits {
        if !of.into_iter().all(|line| found.take(paths[at], line, &mut lines)) {
            break;
        }
    }
    found
}

/// The file `path`, if it is one that lies on this disk, and no link.
fn read(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    (meta.is_file() && meta.len() <= LARGEST && !is_elsewhere(&meta)).then_some(())?;
    std::fs::read(path).ok()
}

/// Whether reading the file would fetch it from a cloud first.
#[cfg(windows)]
fn is_elsewhere(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// Offline, and recalled as it is opened or read.
    const ELSEWHERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    meta.file_attributes() & ELSEWHERE != 0
}

#[cfg(not(windows))]
fn is_elsewhere(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_line_that_is_marked_is_looked_for_and_no_more() {
        assert_eq!(few_words("addToCart"), Some("addToCart"));
        assert_eq!(few_words("  "), None);
        assert_eq!(few_words("one\ntwo"), None);
        assert_eq!(few_words(&"long ".repeat(50)), None);
    }

    #[test]
    fn a_folder_is_looked_through_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..60).map(|n| format!("f{n:02}.txt")).collect();
        for (n, path) in paths.iter().enumerate() {
            let text = if n % 2 == 0 { "one\nhold\n" } else { "none\n" };
            std::fs::write(dir.path().join(path), text).unwrap();
        }
        std::fs::write(dir.path().join("data.txt"), "hold".repeat(400_000)).unwrap();
        let all = paths.iter().map(String::as_str).chain(["data.txt", "gone.txt"]);
        let names = Names::new(all, false);
        let go = |most, time, stop: &(dyn Fn() -> bool + Sync)| {
            let until = Until { most, time: Duration::from_secs(time), stop };
            in_folder(dir.path(), &names, &needle("hold"), &until)
        };
        let found = go(1000, 60, &|| false);
        let of: Vec<&str> = found.files.iter().map(|file| file.path.as_str()).collect();
        let want: Vec<&String> = paths.iter().step_by(2).collect();
        assert_eq!((of.len(), found.cut), (30, false));
        assert!(of.iter().zip(want).all(|(a, b)| a == b), "{of:?}");
        assert_eq!(found.files[0].lines[0].number, 2);
        // What ends it before it is through says so.
        assert!(go(10, 60, &|| false).cut);
        assert_eq!(go(1000, 60, &|| true), Found { cut: true, ..Found::default() });
        assert!(go(1000, 0, &|| false).cut);
    }

    /// What a link leads to is outside of the folder.
    #[test]
    #[cfg(unix)]
    fn a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("secret.txt"), "hold").unwrap();
        std::os::unix::fs::symlink(other.path().join("secret.txt"), dir.path().join("l.txt"))
            .unwrap();
        let until = Until { most: 10, time: Duration::from_secs(60), stop: &|| false };
        let found = in_folder(dir.path(), &Names::new(["l.txt"], false), &needle("hold"), &until);
        assert!(found.files.is_empty());
    }

    fn needle(text: &str) -> Needle {
        Needle::new(text, false).unwrap()
    }

    fn shown(line: &Line) -> Vec<&str> {
        line.marks.iter().map(|at| &line.text[at.clone()]).collect()
    }

    #[test]
    fn a_line_shows_what_was_found_and_a_little_before_it() {
        let line = Line::new(7, "    const left = hold(seats)\r", &needle("hold"));
        assert_eq!((line.number, line.text.as_str()), (7, "const left = hold(seats)"));
        assert_eq!(shown(&line), ["hold"]);
        let far = "\t\treturn answers.filter((one) => one.seat === hold(seats, now))";
        let line = Line::new(1, far, &needle("hold"));
        assert_eq!(line.text, "\u{2026}one.seat === hold(seats, now))");
        // One that is short stays whole, and the end of a long one says more than that end.
        let short = Line::new(1, "  export interface Seats { hold }", &needle("hold"));
        assert_eq!(short.text, "export interface Seats { hold }");
        let end = "import { seats, prices } from '../src/cart/hold'";
        assert_eq!(Line::new(1, end, &needle("hold")).text, "\u{2026}} from '../src/cart/hold'");
        let column = format!("| seats |{}hold |", " ".repeat(40));
        assert_eq!(Line::new(1, &column, &needle("hold")).text, "\u{2026}hold |");
        let packed = format!("{}hold{}", "x".repeat(5000), "y".repeat(5000));
        let line = Line::new(1, &packed, &needle("hold"));
        assert!(line.text.starts_with("\u{2026}xxxxxxxxxxxxxxhold"), "{}", line.text);
        assert!(line.text.ends_with("y\u{2026}") && line.text.chars().count() < 260);
        assert_eq!(shown(&line), ["hold"]);
    }

    /// What a file holds is shown as plain letters: no control character reaches the screen.
    #[test]
    fn a_line_shows_no_control_characters() {
        let line = Line::new(1, "a\u{1b}[2J hold\u{202e}x", &needle("hold"));
        assert_eq!(line.text, "a\u{241b}[2J hold\\u{202E}x");
        assert_eq!(shown(&line), ["hold"]);
        assert_eq!(Line::new(1, "a\thold", &needle("hold")).text, "a  hold");
    }

    #[test]
    fn case_counts_only_when_asked() {
        let any = in_text(b"Fit\nbenefit\nnone\n", &needle("fit"));
        assert_eq!(any.iter().map(|line| line.number).collect::<Vec<_>>(), [1, 2]);
        let own = in_text(b"Fit\nbenefit\n", &Needle::new("Fit", true).unwrap());
        assert_eq!(own.iter().map(|line| line.number).collect::<Vec<_>>(), [1]);
        assert!(in_text(b"fit\0\n", &needle("fit")).is_empty(), "no text");
    }

    #[test]
    fn a_needle_says_something() {
        assert_eq!(Needle::new("a", false), None);
        assert_eq!(Needle::new("  a ", false), None);
        assert_eq!(Needle::new("a\nb", false), None);
        assert_eq!(Needle::new("ab\n", false), Some(needle("ab")));
        // The blanks are a part of it.
        assert_eq!(Needle::new(" ab", false).unwrap().text, " ab");
    }

    #[test]
    fn typing_on_narrows_what_is_there() {
        let mut found = Found::default();
        let mut lines = 0;
        for (path, text) in [("a.rs", "hold"), ("a.rs", "holder"), ("b.rs", "hold")] {
            assert!(found.take(path, Line::new(1, text, &needle("hold")), &mut lines));
        }
        assert_eq!((found.files.len(), found.lines()), (2, 3));
        let less = found.narrowed(&needle("holde"));
        assert_eq!((less.files.len(), less.lines()), (1, 1));
        assert_eq!(less.files[0].lines[0].marks, std::slice::from_ref(&(0..5)));
    }

    #[test]
    fn a_search_that_finds_too_much_says_so() {
        let mut found = Found::default();
        let mut lines = 0;
        let line = || Line::new(1, "hold", &needle("hold"));
        for n in 0..MOST_FILES {
            assert!(found.take(&format!("{n}"), line(), &mut lines));
        }
        assert!(!found.cut);
        assert!(!found.take("one more", line(), &mut lines));
        assert!(found.cut);
    }
}
