//! Finding a file of one folder by its name, or by a part of its path: every name of the folder in
//! one piece of memory, looked through at each key.

use std::collections::HashMap;

use crate::js::js_space;
use crate::picker::{Fit, begins_a_word, has_letters};

/// Every file of a folder, by its path from there with `/` between the parts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Names {
    text: String,
    /// The same in small letters, which is not always as long.
    low: String,
    /// Where each ends in both.
    ends: Vec<(usize, usize)>,
    /// There are more than were read.
    pub cut: bool,
}

impl Names {
    /// Of `paths` those that are files: a folder's ends in `/`.
    pub fn new(paths: impl IntoIterator<Item = impl AsRef<str>>, cut: bool) -> Names {
        let mut names = Names { cut, ..Names::default() };
        for path in paths {
            let path = path.as_ref();
            if path.is_empty() || path.ends_with('/') {
                continue;
            }
            names.text.push_str(path);
            names.low.extend(path.chars().flat_map(char::to_lowercase));
            names.ends.push((names.text.len(), names.low.len()));
        }
        names
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The path at `at`, and the same in small letters.
    fn at(&self, at: usize) -> (&str, &str) {
        let (from, from_low) = at.checked_sub(1).map_or((0, 0), |before| self.ends[before]);
        let (to, to_low) = self.ends[at];
        (&self.text[from..to], &self.low[from_low..to_low])
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).map(|at| self.at(at).0)
    }

    /// What answers `query`, the best first: among those that do it as well as each other the one
    /// opened last, then the shorter name. What has but the letters only where nothing does better.
    pub fn find(&self, query: &Query, most: usize, recent: &[String]) -> Hits {
        let recent: HashMap<&str, usize> =
            recent.iter().enumerate().map(|(at, path)| (path.as_str(), at)).collect();
        let mut hits: Vec<(Rank, usize)> = Vec::new();
        for at in 0..self.len() {
            let (path, low) = self.at(at);
            let Some(fit) = query.fit(low) else { continue };
            let since = recent.get(path).copied().unwrap_or(usize::MAX);
            let name = name_of(low);
            let begins = query.words.first().is_some_and(|word| name.starts_with(word.as_str()));
            let deep = low.matches('/').count();
            hits.push(((fit, since, !begins, name.len(), deep), at));
        }
        if hits.iter().any(|((fit, ..), _)| *fit != Fit::Loose) {
            hits.retain(|((fit, ..), _)| *fit != Fit::Loose);
        }
        let all = hits.len();
        if all > most {
            hits.select_nth_unstable(most);
            hits.truncate(most);
        }
        hits.sort_unstable();
        let hit = |((fit, ..), at): (Rank, usize)| Hit { path: self.at(at).0.to_owned(), fit };
        Hits { best: hits.into_iter().map(hit).collect(), all }
    }

    /// The `most` that lie nearest: what there is to see before anything is typed.
    pub fn nearest(&self, most: usize) -> Hits {
        let mut near: Vec<(usize, usize)> =
            (0..self.len()).map(|at| (self.at(at).1.matches('/').count(), at)).collect();
        near.sort_unstable();
        let hit = |(_, at): (usize, usize)| Hit { path: self.at(at).0.to_owned(), fit: Fit::Row };
        Hits { best: near.into_iter().take(most).map(hit).collect(), all: self.len() }
    }
}

/// How a hit ranks: how well it fits, how long ago it was opened, whether its name begins so, how
/// long that is, and how deep it lies.
type Rank = (Fit, usize, bool, usize, usize);

/// A file that was found, and how well it answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub fit: Fit,
}

/// What was found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hits {
    pub best: Vec<Hit>,
    /// How many there are, those left out too.
    pub all: usize,
}

impl Hits {
    /// What of it answers `query` too: while more is typed, until all are looked through again.
    pub fn narrowed(&self, query: &Query) -> Hits {
        let again = |hit: &Hit| {
            Some(Hit { path: hit.path.clone(), fit: query.fit(&hit.path.to_lowercase())? })
        };
        let best: Vec<Hit> = self.best.iter().filter_map(again).collect();
        Hits { all: best.len(), best }
    }
}

/// The last part of `path`.
pub fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What is looked for: words of a name or of a path, and the line to go to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// In small letters, `/` between the parts of a path.
    words: Vec<String>,
    /// `picker.rs:120:5`, as compilers say it.
    pub line: Option<u32>,
    pub col: Option<u32>,
}

impl Query {
    /// What `text` asks for in the folder `root`, whose own path may stand in front. `None`: nothing.
    pub fn read(text: &str, root: &str) -> Option<Query> {
        let slashes = |text: &str| text.replace('\\', "/").to_lowercase();
        let text = slashes(text.trim_matches(|c| js_space(c) || c == '"'));
        let root = slashes(root);
        let root = root.trim_end_matches('/');
        // Its first `/` may have been read as something else.
        let own = text.strip_prefix(root).or_else(|| text.strip_prefix(root.strip_prefix('/')?));
        let own = own.filter(|_| !root.is_empty());
        let text = own.and_then(|rest| rest.strip_prefix('/')).unwrap_or(&text);
        let text = text.strip_prefix("./").unwrap_or(text);
        let (text, last) = with_number(text);
        let (text, first) = if last.is_some() { with_number(text) } else { (text, None) };
        let (line, col) = if first.is_some() { (first, last) } else { (last, None) };
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        (!words.is_empty()).then_some(Query { words, line, col })
    }

    /// How well the file `low` (its path, in small letters) answers it; `None`: not at all.
    pub fn fit(&self, low: &str) -> Option<Fit> {
        let name = name_of(low);
        let words = || self.words.iter().map(String::as_str);
        if words().all(|word| low.contains(word)) {
            let [word] = self.words.as_slice() else {
                return Some(match () {
                    _ if words().all(|word| begins_a_word(name, word)) => Fit::Words,
                    _ if words().all(|word| name.contains(word)) => Fit::Part,
                    _ => Fit::Row,
                });
            };
            // A path is asked for as one: what ends so, then what has it from a part's begin on.
            let is_path = word.contains('/');
            let ends = low.strip_suffix(word.as_str());
            return Some(match () {
                _ if ends.is_some_and(|rest| rest.is_empty() || rest.ends_with('/')) => Fit::Name,
                _ if is_path && begins_a_word(low, word) => Fit::Words,
                _ if is_path => Fit::Part,
                _ if begins_a_word(name, word) => Fit::Words,
                _ if name.contains(word.as_str()) => Fit::Part,
                _ => Fit::Row,
            });
        }
        let [word] = self.words.as_slice() else { return None };
        (word.chars().count() > 2 && has_letters(name, word)).then_some(Fit::Loose)
    }

    /// Where what was typed stands in `text`, a name or a path: for the row that shows it.
    pub fn marks(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        let mut found: Vec<_> = self
            .words
            .iter()
            .map(|word| if text.contains('/') { word.as_str() } else { name_of(word) })
            .flat_map(|word| crate::find_text::matches(text, word))
            .collect();
        found.sort_by_key(|range| (range.start, range.end));
        let mut from = 0;
        found.retain(|range| {
            let free = range.start >= from;
            from = if free { range.end } else { from };
            free
        });
        found
    }
}

/// `text` without the number behind its last colon, and that one.
fn with_number(text: &str) -> (&str, Option<u32>) {
    let number = text.rsplit_once(':').filter(|(before, _)| !before.is_empty());
    let number = number.and_then(|(before, digits)| Some((before, digits.parse().ok()?)));
    number.filter(|(_, line)| *line > 0).map_or((text, None), |(before, line)| (before, Some(line)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(paths: &[&str]) -> Names {
        Names::new(paths, false)
    }

    fn find(names: &Names, text: &str) -> Vec<String> {
        let hits = names.find(&Query::read(text, "/code/shop").unwrap(), 20, &[]);
        hits.best.into_iter().map(|hit| hit.path).collect()
    }

    #[test]
    fn a_name_goes_before_a_part_and_a_part_before_a_path() {
        let names = names(&[
            "src/hold/a.ts",
            "src/uphold.ts",
            "src/seats/hold.test.ts",
            "src/seats/hold.ts",
            "src/on-hold.ts",
            "docs/household.md",
        ]);
        let want = [
            "src/seats/hold.ts",
            "src/seats/hold.test.ts",
            "src/on-hold.ts",
            "src/uphold.ts",
            "docs/household.md",
            "src/hold/a.ts",
        ];
        // `src/hold/a.ts` has it in its path alone.
        assert_eq!(find(&names, "hold"), want);
        assert_eq!(find(&names, "hold.ts")[0], "src/seats/hold.ts");
        assert_eq!(find(&names, "HOLD TEST"), ["src/seats/hold.test.ts"]);
        assert_eq!(find(&names, "seats hold").len(), 2);
        assert_eq!(find(&names, "zz"), [""; 0]);
    }

    #[test]
    fn a_path_and_a_line_are_read_as_compilers_say_them() {
        let names = names(&["src/seats/hold.ts", "other/src/seats/hold.ts", "src/a.ts"]);
        assert_eq!(find(&names, r"src\seats\hold.ts")[0], "src/seats/hold.ts");
        assert_eq!(find(&names, "/code/shop/src/a.ts"), ["src/a.ts"]);
        assert_eq!(find(&names, "code/shop/src/a.ts"), ["src/a.ts"]);
        assert_eq!(find(&names, "./src/a.ts"), ["src/a.ts"]);
        assert_eq!(find(&names, "\"src/a.ts\""), ["src/a.ts"]);
        let line = |text| Query::read(text, "").map(|query| (query.line, query.col));
        assert_eq!(line("hold.ts:12"), Some((Some(12), None)));
        assert_eq!(line("hold.ts:12:5"), Some((Some(12), Some(5))));
        assert_eq!(line("hold.ts:"), Some((None, None)));
        assert_eq!(line("hold.ts:0"), Some((None, None)));
        assert_eq!(line(":12"), Some((None, None)));
        assert_eq!(line("  "), None);
        assert_eq!(find(&names, "a.ts:3"), ["src/a.ts"]);
    }

    #[test]
    fn letters_alone_count_where_nothing_does_better() {
        let one = names(&["src/files_panel.rs", "src/first.rs"]);
        assert_eq!(find(&one, "filp"), ["src/files_panel.rs"]);
        let both = names(&["src/files_panel.rs", "src/filp.rs"]);
        assert_eq!(find(&both, "filp"), ["src/filp.rs"]);
    }

    #[test]
    fn what_was_opened_last_goes_first_among_equals() {
        let names = names(&["a/mod.rs", "b/mod.rs", "c/mod.rs", "modern.rs"]);
        let query = Query::read("mod", "").unwrap();
        let recent = ["c/mod.rs".to_owned(), "modern.rs".to_owned()];
        let hits = names.find(&query, 2, &recent);
        let best: Vec<&str> = hits.best.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!((best, hits.all), (vec!["c/mod.rs", "modern.rs"], 4));
        let less = hits.narrowed(&Query::read("moder", "").unwrap());
        assert_eq!((less.best[0].path.as_str(), less.all), ("modern.rs", 1));
    }

    #[test]
    fn a_list_has_files_alone_the_nearest_first() {
        let names = Names::new(["src/", "src/b.rs", "README.md", "src/x/c.rs"], true);
        assert_eq!((names.len(), names.cut), (3, true));
        let near = names.nearest(2);
        let near: Vec<&str> = near.best.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(near, ["README.md", "src/b.rs"]);
        assert_eq!(names.paths().last(), Some("src/x/c.rs"));
    }

    /// A letter whose small one is longer moves no other name's place.
    #[test]
    fn small_letters_of_another_length_do_no_harm() {
        let names = names(&["\u{130}stanbul/a.rs", "src/B.rs"]);
        assert_eq!(find(&names, "b.rs"), ["src/B.rs"]);
        assert_eq!(find(&names, "a.rs"), ["\u{130}stanbul/a.rs"]);
    }

    #[test]
    fn what_was_typed_is_marked_where_it_shows() {
        let query = Query::read("seats/hold", "").unwrap();
        assert_eq!(query.marks("on-hold.ts"), std::slice::from_ref(&(3..7)));
        assert_eq!(query.marks("src/seats/hold.ts"), std::slice::from_ref(&(4..14)));
        let both = Query::read("ol hold", "").unwrap();
        assert_eq!(both.marks("Hold.ts"), std::slice::from_ref(&(0..4)));
    }
}
