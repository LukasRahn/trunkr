//! Which words of a changed line changed. In a run of removed lines with added ones after it, each
//! line is laid beside the one it became, and what the two do not share is told. A line that became
//! another one altogether has nothing told: there the whole line is what changed.

use std::collections::HashMap;
use std::ops::Range;

use crate::diff_lines::DiffKind;

/// How much of two lines has to be the same for them to be one line that changed, of 1000.
const ALIKE: usize = 420;
/// A larger block is laid side by side line by line, and only if both sides are as long.
const MOST_PAIRS: usize = 2_500;
/// Two lines with more words than that against each other are not compared word by word.
const MOST_WORDS: usize = 160_000;

/// The parts of each of `texts` that changed, in bytes and in order. `kind`: what each row is.
pub fn changed_words(
    kind: impl Fn(usize) -> DiffKind,
    texts: &[impl AsRef<str>],
) -> Vec<Vec<Range<usize>>> {
    let mut changed = vec![Vec::new(); texts.len()];
    let mut at = 0;
    while at < texts.len() {
        // git's own note stands between the two, and is none of them.
        let mut run = |own: DiffKind| -> Vec<usize> {
            let mut rows = Vec::new();
            while at < texts.len() && (kind(at) == own || kind(at) == DiffKind::Meta) {
                if kind(at) == own {
                    rows.push(at);
                }
                at += 1;
            }
            rows
        };
        let (gone, new) = (run(DiffKind::Del), run(DiffKind::Add));
        if gone.is_empty() && new.is_empty() {
            at += 1;
            continue;
        }
        let line = |row: &usize| words(texts[*row].as_ref());
        let old: Vec<Vec<Word>> = gone.iter().map(line).collect();
        let added: Vec<Vec<Word>> = new.iter().map(line).collect();
        for (a, b) in pairs(&old, &added) {
            let (mine, its) = between(&old[a], &added[b]);
            (changed[gone[a]], changed[new[b]]) = (mine, its);
        }
    }
    changed
}

/// A word, a run of blanks or a single sign, and where it begins.
type Word<'a> = (usize, &'a str);

fn words(text: &str) -> Vec<Word<'_>> {
    #[derive(PartialEq)]
    enum Of {
        Word,
        Blank,
        Sign,
    }
    let of = |c: char| match c {
        // No blanks stand between the words of these scripts.
        '\u{2e80}'.. => Of::Sign,
        c if c.is_alphanumeric() || c == '_' => Of::Word,
        c if c.is_whitespace() => Of::Blank,
        _ => Of::Sign,
    };
    let mut all: Vec<Word> = Vec::new();
    let mut last = Of::Sign;
    let mut from = 0;
    for (at, c) in text.char_indices() {
        let now = of(c);
        if at > 0 && (now == Of::Sign || now != last) {
            all.push((from, &text[from..at]));
            from = at;
        }
        last = now;
    }
    if from < text.len() {
        all.push((from, &text[from..]));
    }
    all
}

fn weight(word: &str) -> usize {
    if word.trim().is_empty() { 0 } else { word.chars().count() }
}

/// Which line of `new` each of `old` became, both in their order.
fn pairs(old: &[Vec<Word>], new: &[Vec<Word>]) -> Vec<(usize, usize)> {
    if old.is_empty() || new.is_empty() {
        return Vec::new();
    }
    if old.len() * new.len() > MOST_PAIRS {
        let beside = old.len() == new.len();
        let all = (0..old.len()).filter(|_| beside).map(|at| (at, at));
        return all
            .filter(|&(a, b)| alike(&counted(&old[a]), &counted(&new[b])) >= ALIKE)
            .collect();
    }
    let (mine, its): (Vec<_>, Vec<_>) =
        (old.iter().map(|l| counted(l)).collect(), new.iter().map(|l| counted(l)).collect());
    // The best sum of likeness of the lines before each pair.
    let wide = new.len() + 1;
    let mut best = vec![0_usize; (old.len() + 1) * wide];
    let mut like = vec![0_usize; old.len() * new.len()];
    for a in 0..old.len() {
        for b in 0..new.len() {
            let both = alike(&mine[a], &its[b]);
            let both = if both < ALIKE { 0 } else { both };
            like[a * new.len() + b] = both;
            let with = if both == 0 { 0 } else { best[a * wide + b] + both };
            best[(a + 1) * wide + b + 1] =
                with.max(best[a * wide + b + 1]).max(best[(a + 1) * wide + b]);
        }
    }
    let (mut a, mut b) = (old.len(), new.len());
    let mut all = Vec::new();
    while a > 0 && b > 0 {
        let both = like[(a - 1) * new.len() + b - 1];
        let here = best[a * wide + b];
        if both > 0 && here == best[(a - 1) * wide + b - 1] + both {
            all.push((a - 1, b - 1));
            (a, b) = (a - 1, b - 1);
        } else if here == best[(a - 1) * wide + b] {
            a -= 1;
        } else {
            b -= 1;
        }
    }
    all.reverse();
    all
}

/// The words of a line without its blanks, how often each is there, and how much they weigh.
struct Counted<'a> {
    words: HashMap<&'a str, usize>,
    weight: usize,
}

fn counted<'a>(line: &[Word<'a>]) -> Counted<'a> {
    let mut words = HashMap::new();
    let mut whole = 0;
    for (_, word) in line {
        let heavy = weight(word);
        if heavy > 0 {
            *words.entry(*word).or_default() += 1;
            whole += heavy;
        }
    }
    Counted { words, weight: whole }
}

/// How much of the two is the same, of 1000.
fn alike(a: &Counted, b: &Counted) -> usize {
    let whole = a.weight + b.weight;
    if whole == 0 {
        return 0;
    }
    let both = a.words.iter().filter_map(|(word, n)| Some((word, *n.min(b.words.get(word)?))));
    both.map(|(word, n)| 2 * n * weight(word)).sum::<usize>() * 1000 / whole
}

/// What of the two lines is not in the other one. Nothing where too little is left of it.
fn between(old: &[Word], new: &[Word]) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let same = |(a, b): &(&Word, &Word)| a.1 == b.1;
    let head = old.iter().zip(new).take_while(same).count();
    let left = old.len().min(new.len()) - head;
    let tail = old.iter().rev().zip(new.iter().rev()).take(left).take_while(same).count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let (mut kept_a, mut kept_b) = (vec![false; a.len()], vec![false; b.len()]);
    if a.len() * b.len() <= MOST_WORDS {
        for (x, y) in in_both(a, b) {
            (kept_a[x], kept_b[y]) = (true, true);
        }
    }
    let share = |line: &[Word], part: &[Word], kept: &[bool]| {
        let heavy = |words: &mut dyn Iterator<Item = &Word>| words.map(|w| weight(w.1)).sum();
        let whole: usize = heavy(&mut line.iter());
        let gone: usize = heavy(&mut part.iter().zip(kept).filter(|(_, k)| !**k).map(|(w, _)| w));
        (whole, whole - gone)
    };
    let ((all_a, same_a), (all_b, same_b)) = (share(old, a, &kept_a), share(new, b, &kept_b));
    if (same_a + same_b) * 1000 < (all_a + all_b) * ALIKE {
        return (Vec::new(), Vec::new());
    }
    (joined(a, &kept_a), joined(b, &kept_b))
}

/// The words both have in the same order, as many as there can be.
fn in_both(a: &[Word], b: &[Word]) -> Vec<(usize, usize)> {
    let wide = b.len() + 1;
    let mut most = vec![0_u32; (a.len() + 1) * wide];
    for x in (0..a.len()).rev() {
        for y in (0..b.len()).rev() {
            most[x * wide + y] = match a[x].1 == b[y].1 {
                // A word counts for more than the blank beside it.
                true => most[(x + 1) * wide + y + 1] + 1 + 3 * weight(a[x].1).min(4) as u32,
                false => most[(x + 1) * wide + y].max(most[x * wide + y + 1]),
            };
        }
    }
    let (mut x, mut y) = (0, 0);
    let mut all = Vec::new();
    while x < a.len() && y < b.len() {
        if a[x].1 == b[y].1 {
            all.push((x, y));
            (x, y) = (x + 1, y + 1);
        } else if most[(x + 1) * wide + y] >= most[x * wide + y + 1] {
            x += 1;
        } else {
            y += 1;
        }
    }
    all
}

/// The parts of a line that are not kept. A blank between two of them is one too: they read as one.
fn joined(line: &[Word], kept: &[bool]) -> Vec<Range<usize>> {
    let mut all: Vec<Range<usize>> = Vec::new();
    // Whether only blanks came since the last one.
    let mut near = false;
    for ((at, word), kept) in line.iter().zip(kept) {
        if *kept {
            near &= weight(word) == 0;
            continue;
        }
        let end = at + word.len();
        match all.last_mut().filter(|last| near || last.end == *at) {
            Some(last) => last.end = end,
            None => all.push(*at..end),
        }
        near = true;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is told of each line of a diff, in the words themselves.
    fn told(diff: &str) -> Vec<(String, Vec<String>)> {
        let kinds: Vec<DiffKind> = diff
            .lines()
            .map(|line| match line.as_bytes()[0] {
                b'+' => DiffKind::Add,
                b'-' => DiffKind::Del,
                b'\\' => DiffKind::Meta,
                _ => DiffKind::Ctx,
            })
            .collect();
        let texts: Vec<&str> = diff.lines().map(|line| &line[1..]).collect();
        let words = changed_words(|at| kinds[at], &texts);
        let one = |(text, parts): (&&str, Vec<Range<usize>>)| {
            let parts = parts.into_iter().map(|part| text[part].to_owned()).collect();
            (text.trim().to_owned(), parts)
        };
        texts.iter().zip(words).map(one).collect()
    }

    fn nothing(lines: usize) -> Vec<Vec<String>> {
        vec![Vec::new(); lines]
    }

    fn parts(diff: &str) -> Vec<Vec<String>> {
        told(diff).into_iter().map(|(_, parts)| parts).collect()
    }

    /// WHEN a word of a line changed, THEN that word is told on both sides, and nothing else.
    #[test]
    fn the_word_that_changed_is_told() {
        assert_eq!(
            parts(" fn a()\n-    let total = sum(items);\n+    let total = count(items);\n }"),
            [vec![], vec!["sum".to_owned()], vec!["count".into()], vec![]]
        );
        // What was put in alone is told alone.
        assert_eq!(parts("-send(name);\n+send(name, true);"), [vec![], vec![", true".to_owned()]]);
        // Words beside each other read as one part.
        assert_eq!(
            parts("-// the old way to say it here\n+// one new way to say it here"),
            [vec!["the old".to_owned()], vec!["one new".into()]]
        );
        // How far it stands in.
        assert_eq!(
            parts("-  return total;\n+      return total;"),
            [vec!["  ".to_owned()], vec!["      ".into()]]
        );
    }

    /// WHEN little of a line is left, THEN no word of it is told: all of it is new.
    #[test]
    fn a_line_that_became_another_one_has_nothing_told() {
        assert_eq!(parts("-let a = open(path);\n+// Nobody asks for it any more"), nothing(2));
        assert_eq!(parts("-\n+let a = 1;"), nothing(2));
        // The end of the line alone.
        assert_eq!(parts("-same\n+same"), nothing(2));
    }

    /// WHEN lines came between, THEN each line is laid beside the one it became.
    #[test]
    fn a_line_finds_the_one_it_became() {
        let all = told(
            "-let width = 10;\n-let height = 20;\n+// The room it takes\n+let width = 12;\n+let colour = red;\n+let height = 24;",
        );
        let said: Vec<_> = all.iter().filter(|(_, parts)| !parts.is_empty()).collect();
        assert_eq!(
            said,
            [
                &("let width = 10;".to_owned(), vec!["10".to_owned()]),
                &("let height = 20;".into(), vec!["20".into()]),
                &("let width = 12;".into(), vec!["12".into()]),
                &("let height = 24;".into(), vec!["24".into()]),
            ]
        );
    }

    /// git's note on the end of a file stands between the two lines.
    #[test]
    fn a_note_between_the_two_is_passed() {
        assert_eq!(
            parts("-last one here\n\\ No newline at end of file\n+last two here"),
            [vec!["one".to_owned()], vec![], vec!["two".into()]]
        );
        // Lines that stand apart are none that changed into each other.
        assert_eq!(parts("-let a = 1;\n between\n+let a = 2;"), nothing(3));
    }

    #[test]
    fn words_of_other_scripts_are_cut_where_they_are() {
        let all = parts("-größe über alles\n+größer über alles\n");
        assert_eq!(all, [vec!["größe".to_owned()], vec!["größer".into()]]);
        let all = parts("-設定を開く\n+設定を閉じる\n");
        assert_eq!(all, [vec!["開く".to_owned()], vec!["閉じる".into()]]);
    }

    /// A block of thousands of lines, and lines of thousands of words, cost no more than a moment.
    #[test]
    fn what_is_too_large_is_left_alone() {
        let many = |sign: char, word: &str| {
            (0..3_000).map(|n| format!("{sign}let a{n} = {word};\n")).collect::<String>()
        };
        let all = parts(&(many('-', "old") + &many('+', "new")));
        assert_eq!(
            (all.len(), &all[0], &all[5_999]),
            (6_000, &vec!["old".to_owned()], &vec!["new".into()])
        );
        let all = parts(&(many('-', "old") + &many('+', "new") + "+one more"));
        assert!(all.iter().all(Vec::is_empty));
        let long = |word: &str| format!("{word} ").repeat(2_000);
        let all = parts(&format!("-{}\n+{}\n", long("a"), long("b")));
        assert!(all.iter().all(Vec::is_empty));
    }
}
