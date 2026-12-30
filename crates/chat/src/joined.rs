//! What several edits of one file come to: one diff from before the first of them to after the last.
//! A line that was added and changed again shows as it is in the end, one that was changed back does
//! not show at all.
//!
//! An edit only tells the lines around it. So the file is known in pieces ([`Seg`]): what an edit
//! said, and how many lines nobody spoke of lie between. Where the next edit speaks of a line that is
//! known, the two have to say the same. If they do not, somebody else wrote in between, and what
//! follows stands for itself ([`Joined::parts`]) instead of being guessed together.

use trunkr_core::diff_lines::{DiffKind, DiffLine, hunk_start};

use crate::model::FileChange;

/// Lines around a change.
const AROUND: usize = 3;
/// A file is joined up to this many lines that are known; a longer one stands in parts.
const MOST: usize = 20_000;

/// The changes of one file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Joined {
    /// One diff as a rule. Several where a later edit does not follow from what the ones before it
    /// said; each has the numbers of its own time.
    pub parts: Vec<Vec<DiffLine>>,
    pub added: usize,
    pub removed: usize,
    /// Not every line is there.
    pub cut: bool,
    /// The file was not there before.
    pub new: bool,
    /// It is not there any more.
    pub gone: bool,
}

impl Joined {
    /// Nothing is left of it: it was changed back, or made and deleted.
    pub fn is_nothing(&self) -> bool {
        self.parts.is_empty()
    }

    fn take(&mut self, part: Part<'_>) {
        let (rows, added, removed) = match part.own {
            Some(own) => (own.lines.clone(), own.added, own.removed),
            None => {
                let rows = part.file.rows();
                let count = |kind| rows.iter().filter(|row| row.kind == kind).count();
                let (added, removed) = (count(DiffKind::Add), count(DiffKind::Del));
                (rows, added, removed)
            }
        };
        self.added += added;
        self.removed += removed;
        self.cut |= part.own.is_some_and(|own| own.cut);
        self.new |= self.parts.is_empty() && part.file.new;
        self.gone = part.file.gone;
        if !rows.is_empty() {
            self.parts.push(rows);
        }
    }
}

/// A run of edits that follow from each other.
struct Part<'a> {
    file: File,
    /// The only edit of it: shown as it was told, with what it says of the place it is at.
    own: Option<&'a FileChange>,
    /// Not all of it is known, so nothing can follow from it.
    shut: bool,
    count: u32,
}

/// Joins the edits of one file, the oldest first.
pub fn join<'a>(edits: impl IntoIterator<Item = &'a FileChange>) -> Joined {
    let mut all = Joined::default();
    let mut part: Option<Part<'_>> = None;
    for edit in edits {
        if let Some(part) = &mut part
            && !edit.cut
            && !part.shut
            && let Some(file) = part.file.with(&edit.lines, part.count)
        {
            (part.file, part.own) = (file, None);
            part.count += 1;
            continue;
        }
        if let Some(part) = part.take() {
            all.take(part);
        }
        let file = File::default().with(&edit.lines, 0);
        let shut = edit.cut || file.is_none();
        part = Some(Part { file: file.unwrap_or_default(), own: Some(edit), shut, count: 1 });
    }
    if let Some(part) = part {
        all.take(part);
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Is {
    /// In the file before and after.
    Kept,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
enum Seg {
    /// So many lines nobody spoke of.
    Same(u32),
    Line {
        is: Is,
        text: String,
        /// Which edit it is of.
        by: u32,
    },
}

/// What is known of a file, before the first edit and after the last.
#[derive(Clone, Debug, Default)]
struct File {
    segs: Vec<Seg>,
    /// All of its lines are known.
    whole: bool,
    new: bool,
    gone: bool,
}

/// The way through a file along an edit.
struct Walk<'a> {
    file: &'a File,
    next: usize,
    /// Lines already passed of a [`Seg::Same`].
    used: u32,
    /// The number of the next line, as the edit counts.
    at: u32,
    out: Vec<Seg>,
}

impl Walk<'_> {
    fn same(&mut self, lines: u32) {
        match self.out.last_mut() {
            _ if lines == 0 => {}
            Some(Seg::Same(n)) => *n = n.saturating_add(lines),
            _ => self.out.push(Seg::Same(lines)),
        }
        self.at = self.at.saturating_add(lines);
    }

    /// Passes what is gone by now: the edit knows nothing of it.
    fn pass_gone(&mut self) {
        while let Some(seg @ Seg::Line { is: Is::Removed, .. }) = self.file.segs.get(self.next) {
            self.out.push(seg.clone());
            self.next += 1;
        }
    }

    /// Goes on to line `to`. `false`: the file has no such line, or it lies behind.
    fn go(&mut self, to: u32) -> bool {
        loop {
            self.pass_gone();
            if self.at >= to {
                return self.at == to;
            }
            match self.file.segs.get(self.next) {
                Some(Seg::Same(n)) => {
                    let lines = (n - self.used).min(to - self.at);
                    self.same(lines);
                    self.used += lines;
                    if self.used == *n {
                        (self.next, self.used) = (self.next + 1, 0);
                    }
                }
                Some(seg) => {
                    self.out.push(seg.clone());
                    (self.next, self.at) = (self.next + 1, self.at + 1);
                }
                None if self.file.whole => return false,
                None => self.same(to - self.at),
            }
        }
    }

    /// The next line, which reads `text`: it stays, or goes with edit `by`. `false`: it reads
    /// otherwise.
    fn line(&mut self, text: &str, goes: Option<u32>) -> bool {
        self.pass_gone();
        let mut was = Is::Kept;
        let mut of = 0;
        match self.file.segs.get(self.next) {
            Some(Seg::Same(n)) => {
                self.used += 1;
                if self.used == *n {
                    (self.next, self.used) = (self.next + 1, 0);
                }
            }
            Some(Seg::Line { is, text: known, by }) => {
                if !reads_as(known, text) {
                    return false;
                }
                (was, of) = (*is, *by);
                self.next += 1;
            }
            None if self.file.whole => return false,
            None => {}
        }
        self.at = self.at.saturating_add(1);
        let is = match (was, goes) {
            // It came and went.
            (Is::Added, Some(_)) => return true,
            (_, Some(_)) => Is::Removed,
            (was, None) => was,
        };
        self.out.push(Seg::Line { is, text: text.to_owned(), by: goes.unwrap_or(of) });
        true
    }

    fn rest(mut self) -> Vec<Seg> {
        if let Some(Seg::Same(n)) = self.file.segs.get(self.next) {
            let left = n - self.used;
            self.same(left);
            self.next += 1;
        }
        self.out.extend(self.file.segs[self.next.min(self.file.segs.len())..].iter().cloned());
        self.out
    }
}

/// The end of a line is not worth a difference: one agent leaves the carriage return out.
fn reads_as(a: &str, b: &str) -> bool {
    a.trim_end() == b.trim_end()
}

fn words(row: &DiffLine) -> &str {
    row.text.get(1..).unwrap_or_default()
}

/// Whether `rows` are a whole new file.
fn makes(rows: &[DiffLine]) -> bool {
    let rows = match rows.first() {
        Some(first) if first.kind == DiffKind::Hunk => {
            if hunk_start(&first.text).is_none_or(|(old, _)| old != 0) {
                return false;
            }
            &rows[1..]
        }
        _ => rows,
    };
    let mut numbers = 1..;
    !rows.is_empty() && rows.iter().all(|r| r.kind == DiffKind::Add && r.new_line == numbers.next())
}

/// Whether `rows` are all of a file, going.
fn deletes(rows: &[DiffLine]) -> bool {
    let Some((first, rows)) = rows.split_first() else { return false };
    let mut numbers = 1..;
    hunk_start(&first.text).is_some_and(|(_, new)| new == 0)
        && !rows.is_empty()
        && rows.iter().all(|r| r.kind == DiffKind::Del && r.old_line == numbers.next())
}

impl File {
    /// The file after one more edit, the `by`th. `None`: it does not follow from what is known.
    fn with(&self, rows: &[DiffLine], by: u32) -> Option<File> {
        if self.segs.len() + rows.len() > MOST {
            return None;
        }
        if makes(rows) {
            return self.made(rows, by);
        }
        let mut walk = Walk { file: self, next: 0, used: 0, at: 1, out: Vec::new() };
        // How many more lines the file has after the edit than before, up to here.
        let mut more = 0_i64;
        let mut hunks = rows.chunk_by(|_, next| next.kind != DiffKind::Hunk);
        let fits = hunks.all(|hunk| {
            let hunk = &hunk[usize::from(hunk[0].kind == DiffKind::Hunk)..];
            let old = hunk.iter().find(|r| r.kind != DiffKind::Add && r.kind != DiffKind::Meta);
            let at = match (old, hunk.first()) {
                (Some(row), _) => row.old_line,
                (None, Some(row)) => {
                    row.new_line.and_then(|n| u32::try_from(i64::from(n) - more).ok())
                }
                (None, None) => return true,
            };
            at.is_some_and(|at| walk.go(at.max(1)))
                && hunk.iter().all(|row| match row.kind {
                    DiffKind::Ctx => walk.line(words(row), None),
                    DiffKind::Del => {
                        more -= 1;
                        walk.line(words(row), Some(by))
                    }
                    DiffKind::Add => {
                        more += 1;
                        let text = words(row).to_owned();
                        walk.out.push(Seg::Line { is: Is::Added, text, by });
                        true
                    }
                    DiffKind::Hunk | DiffKind::Meta => true,
                })
        });
        if !fits {
            return None;
        }
        let segs = settled(walk.rest());
        let gone = deletes(rows);
        Some(File { segs, whole: self.whole || gone, new: self.new, gone })
    }

    /// It is written anew, all of it.
    fn made(&self, rows: &[DiffLine], by: u32) -> Option<File> {
        let first = self.segs.is_empty() && !self.whole;
        if !first && !self.whole {
            return None;
        }
        let was = self.segs.iter().filter_map(|seg| match seg {
            Seg::Line { is: Is::Added, .. } | Seg::Same(_) => None,
            Seg::Line { is: Is::Removed, .. } => Some(seg.clone()),
            Seg::Line { text, .. } => Some(Seg::Line { is: Is::Removed, text: text.clone(), by }),
        });
        let now = rows.iter().filter(|r| r.kind == DiffKind::Add);
        let now = now.map(|r| Seg::Line { is: Is::Added, text: words(r).to_owned(), by });
        let segs = settled(was.chain(now).collect());
        Some(File { segs, whole: true, new: first || self.new, gone: false })
    }

    /// The diff, with a few lines around each change.
    fn rows(&self) -> Vec<DiffLine> {
        let (mut old, mut new) = (1_u32, 1_u32);
        // Each known line with its numbers; `None` where there is a gap.
        let mut known = Vec::with_capacity(self.segs.len());
        for seg in &self.segs {
            match seg {
                Seg::Same(n) => {
                    (old, new) = (old.saturating_add(*n), new.saturating_add(*n));
                    known.push(None);
                }
                Seg::Line { is, text, .. } => {
                    let (kind, sign) = match is {
                        Is::Kept => (DiffKind::Ctx, ' '),
                        Is::Added => (DiffKind::Add, '+'),
                        Is::Removed => (DiffKind::Del, '-'),
                    };
                    let row = DiffLine {
                        kind,
                        text: format!("{sign}{text}"),
                        old_line: (kind != DiffKind::Add).then_some(old),
                        new_line: (kind != DiffKind::Del).then_some(new),
                    };
                    known.push(Some((row, old, new)));
                    old += u32::from(kind != DiffKind::Add);
                    new += u32::from(kind != DiffKind::Del);
                }
            }
        }
        // Which lines are near a change: `far` counts from the last one, there and back.
        let mut near = vec![false; known.len()];
        let mut mark = |at: usize, far: &mut usize| {
            *far = match &known[at] {
                None => usize::MAX,
                Some((row, ..)) if row.kind != DiffKind::Ctx => 0,
                Some(_) => far.saturating_add(1),
            };
            near[at] |= *far <= AROUND;
        };
        let mut far = usize::MAX;
        (0..known.len()).for_each(|at| mark(at, &mut far));
        far = usize::MAX;
        (0..known.len()).rev().for_each(|at| mark(at, &mut far));
        let mut out = Vec::new();
        let mut open = false;
        let mut hunk = 0;
        for (row, near) in known.into_iter().zip(near) {
            let Some((row, old, new)) = row.filter(|_| near) else {
                open = false;
                continue;
            };
            if !std::mem::replace(&mut open, true) {
                hunk = out.len();
                let head = DiffLine {
                    kind: DiffKind::Hunk,
                    text: format!("@@ -{old} +{new} @@"),
                    old_line: None,
                    new_line: None,
                };
                out.push(head);
            }
            out.push(row);
        }
        // A new file is one piece: no line says where it is.
        if self.new && self.whole && hunk == 0 && !out.is_empty() {
            out.remove(0);
        }
        out
    }
}

/// `segs` with each place that two edits changed compared anew: what is the same again is no change.
fn settled(segs: Vec<Seg>) -> Vec<Seg> {
    let changed = |seg: &Seg| !matches!(seg, Seg::Same(_) | Seg::Line { is: Is::Kept, .. });
    let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
    let mut run: Vec<Seg> = Vec::new();
    for seg in segs {
        if changed(&seg) {
            run.push(seg);
            continue;
        }
        settle(&mut run, &mut out);
        out.push(seg);
    }
    settle(&mut run, &mut out);
    out
}

fn settle(run: &mut Vec<Seg>, out: &mut Vec<Seg>) {
    let edits = run.iter().filter_map(|seg| match seg {
        Seg::Line { by, .. } => Some(*by),
        Seg::Same(_) => None,
    });
    let (first, last) = (edits.clone().min(), edits.max());
    if first == last {
        return out.append(run);
    }
    let by = last.unwrap_or_default();
    let side = |side: Is| -> Vec<&str> {
        let texts = run.iter().filter_map(|seg| match seg {
            Seg::Line { is, text, .. } if *is == side => Some(text.as_str()),
            _ => None,
        });
        texts.collect()
    };
    let line = |is, text: &str| Seg::Line { is, text: text.to_owned(), by };
    out.extend(compare(&side(Is::Removed), &side(Is::Added), line));
    run.clear();
}

/// What makes `new` out of `old`, every line of both.
fn compare(old: &[&str], new: &[&str], line: impl Fn(Is, &str) -> Seg) -> Vec<Seg> {
    let all = old.len() + new.len();
    if old.is_empty() || new.is_empty() || all > MOST / 4 {
        let gone = old.iter().map(|text| line(Is::Removed, text));
        return gone.chain(new.iter().map(|text| line(Is::Added, text))).collect();
    }
    if old == new {
        return old.iter().map(|text| line(Is::Kept, text)).collect();
    }
    let text = |lines: &[&str]| lines.iter().map(|l| format!("{l}\n")).collect::<String>();
    let (old, new) = (text(old), text(new));
    let patch = diffy::DiffOptions::new().set_context_len(all).create_patch(&old, &new);
    let rows = patch.hunks().iter().flat_map(|hunk| hunk.lines());
    rows.map(|row| {
        let (is, text) = match row {
            diffy::Line::Context(text) => (Is::Kept, text),
            diffy::Line::Delete(text) => (Is::Removed, text),
            diffy::Line::Insert(text) => (Is::Added, text),
        };
        line(is, text.strip_suffix('\n').unwrap_or(text))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{between, change};

    fn edit(old: &str, new: &str) -> FileChange {
        change("a.txt", between(old, new))
    }

    fn lines(range: std::ops::RangeInclusive<u32>) -> Vec<String> {
        range.map(|n| format!("line {n}")).collect()
    }

    fn text(lines: &[String]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    /// The rows without their context.
    fn said(rows: &[DiffLine]) -> Vec<String> {
        let changed = |r: &&DiffLine| matches!(r.kind, DiffKind::Add | DiffKind::Del);
        rows.iter()
            .filter(changed)
            .map(|r| format!("{}:{}", r.old_line.or(r.new_line).unwrap_or(0), r.text))
            .collect()
    }

    /// Whatever the edits are, joined they are what a comparison of the first and the last text
    /// says.
    fn holds(texts: &[String]) -> Joined {
        let edits: Vec<FileChange> = texts.windows(2).map(|w| edit(&w[0], &w[1])).collect();
        let joined = join(&edits);
        let whole = edit(&texts[0], &texts[texts.len() - 1]);
        assert_eq!((joined.added, joined.removed), (whole.added, whole.removed), "{joined:#?}");
        let rows: Vec<DiffLine> = joined.parts.concat();
        assert_eq!(said(&rows), said(&whole.lines));
        joined
    }

    /// WHEN several edits change a file in one turn THEN there is one diff from before the first to
    /// after the last: a line changed twice shows once, and later lines have their last numbers.
    #[test]
    fn edits_of_one_file_are_one_diff() {
        let one = lines(1..=40);
        let mut two = one.clone();
        two[9] = "changed".into();
        two.splice(20..20, ["more".to_owned(), "and more".to_owned()]);
        let mut three = two.clone();
        three[9] = "changed again".into();
        three.remove(20);
        three.insert(0, "first".into());
        let mut four = three.clone();
        four[35] = "far away".into();
        let all = [one, two, three, four].map(|t| text(&t));
        let joined = holds(&all);
        assert_eq!(joined.parts.len(), 1);
        assert_eq!(joined.parts[0].iter().filter(|r| r.kind == DiffKind::Hunk).count(), 4);
    }

    /// WHEN a change is taken back in the same turn THEN nothing of it is left, and a file that is as
    /// it was, or that came and went, is no change at all.
    #[test]
    fn what_was_changed_back_is_no_change() {
        let one = lines(1..=20);
        let mut two = one.clone();
        two[4] = "other".into();
        two[12] = "stays".into();
        let mut three = two.clone();
        three[4] = one[4].clone();
        let all = [&one, &two, &three].map(|t| text(t));
        assert_eq!(holds(&all).added, 1);
        assert!(join(&[edit(&all[0], &all[1]), edit(&all[1], &all[0])]).is_nothing());
        let (made, gone) = (edit("", "a\nb\n"), edit("a\nb\n", ""));
        assert!(join(&[made.clone(), gone.clone()]).is_nothing());
        let back = join(&[gone, made]);
        assert!(back.is_nothing(), "{back:?}");
    }

    /// WHEN a file is made and worked on THEN it is a new file as it is in the end.
    #[test]
    fn a_new_file_is_new_as_it_ends() {
        let made = change("a.txt", trunkr_core::diff_lines::added_lines("a\nb\nc\n"));
        let then = edit("a\nb\nc\n", "a\nB\nc\nd\n");
        let joined = join(&[made.clone(), then]);
        assert!(joined.new && !joined.gone);
        assert_eq!((joined.added, joined.removed), (4, 0));
        let rows: Vec<&str> = joined.parts[0].iter().map(|r| r.text.as_str()).collect();
        assert_eq!(rows, ["+a", "+B", "+c", "+d"], "no line says where it is");
        assert_eq!(join(&[made]).parts[0][0].new_line, Some(1));
    }

    /// WHEN somebody else wrote into the file between two edits THEN the second one stands for itself
    /// under the first; nothing is guessed.
    #[test]
    fn an_edit_that_does_not_follow_stands_for_itself() {
        let one = lines(1..=9);
        let mut two = one.clone();
        two[4] = "mine".into();
        let mut other = two.clone();
        other[5] = "theirs".into();
        let mut three = other.clone();
        three[4] = "mine again".into();
        let [one, two, other, three] = [&one, &two, &other, &three].map(|t| text(t));
        let joined = join(&[edit(&one, &two), edit(&other, &three)]);
        assert_eq!(joined.parts.len(), 2);
        assert_eq!((joined.added, joined.removed), (2, 2));
        // An edit whose lines have no numbers says not where it is either.
        let mut bare = edit(&two, &three);
        bare.lines.retain(|l| l.kind != DiffKind::Hunk);
        bare.lines.iter_mut().for_each(|l| (l.old_line, l.new_line) = (None, None));
        assert_eq!(join(&[edit(&one, &two), bare]).parts.len(), 2);
    }

    /// Edits at random places: joined they say what a comparison says, or at least lead from the
    /// first text to the last.
    #[test]
    fn many_edits_lead_from_the_first_text_to_the_last() {
        let mut seed = 7_u64;
        let mut dice = move |n: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for round in 0..60 {
            let first = lines(1..=30);
            let (mut now, mut edits) = (first.clone(), Vec::new());
            for step in 0..12 {
                let was = now.clone();
                for _ in 0..=dice(3) {
                    let at = dice(now.len().max(1)).min(now.len().saturating_sub(1));
                    match dice(4) {
                        0 if now.len() > 1 => _ = now.remove(at),
                        1 => now.insert(at, format!("new {round} {step}")),
                        2 => now[at] = format!("line {}", dice(30)),
                        _ => now[at] = format!("other {}", dice(5)),
                    }
                }
                edits.push(edit(&text(&was), &text(&now)));
            }
            let joined = join(&edits);
            assert_eq!(joined.parts.len(), usize::from(first != now));
            let mut made = Vec::new();
            let mut from = 0;
            for row in joined.parts.concat() {
                if row.kind == DiffKind::Hunk {
                    continue;
                }
                if let Some(old) = row.old_line {
                    let old = old as usize - 1;
                    made.extend_from_slice(&first[from..old]);
                    assert_eq!(row.text[1..], first[old]);
                    from = old + 1;
                }
                if let Some(new) = row.new_line {
                    if row.old_line.is_none() {
                        // Lines nobody touched lie before it.
                        while made.len() + 1 < new as usize {
                            made.push(first[from].clone());
                            from += 1;
                        }
                    }
                    assert_eq!(new as usize, made.len() + 1, "round {round}");
                    made.push(row.text[1..].to_owned());
                }
            }
            made.extend_from_slice(&first[from..]);
            assert_eq!(made, now, "round {round}");
        }
    }
}
