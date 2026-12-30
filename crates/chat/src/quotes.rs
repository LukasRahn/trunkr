//! A message of the user's as it is shown: what they quote in it apart from what they say about it.
//! Notes on a turn's changes and a reply to an answer both quote lines with `> `.

use crate::model::prefix;

/// A message that is longer shows its beginning.
const LONG: usize = 1800;
const LINES: usize = 24;
/// So many lines of it.
const HEAD: usize = 12;
/// And so many of each quote.
const QUOTE: usize = 3;
/// A longer line names no place.
const PLACE: usize = 400;

/// The place lines are quoted from, `src/cart.js:19-24`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// As the message has it.
    pub words: String,
    pub path: String,
    pub line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Words(String),
    /// Lines without the `>` they begin with.
    Quote {
        of: Option<Place>,
        text: String,
    },
}

impl Piece {
    fn text(&self) -> &str {
        match self {
            Piece::Words(text) | Piece::Quote { text, .. } => text,
        }
    }

    fn with(&self, text: String) -> Piece {
        match self {
            Piece::Words(_) => Piece::Words(text),
            Piece::Quote { of, .. } => Piece::Quote { of: of.clone(), text },
        }
    }
}

/// `text` in its pieces, without the blank lines around each.
pub fn pieces(text: &str) -> Vec<Piece> {
    let mut all: Vec<Piece> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for run in lines.chunk_by(|a, b| quoted(a).is_some() == quoted(b).is_some()) {
        let quote: Vec<&str> = run.iter().filter_map(|line| quoted(line)).collect();
        if quote.iter().all(|line| line.trim().is_empty()) {
            let words = around(run);
            if !words.is_empty() {
                all.push(Piece::Words(words));
            }
            continue;
        }
        // The line over it may say where it is from.
        let mut of = None;
        if let Some(Piece::Words(before)) = all.last() {
            let (rest, last) = before.rsplit_once('\n').unwrap_or(("", before));
            of = place(last);
            if of.is_some() {
                let rest = rest.trim_end().to_owned();
                all.pop();
                if !rest.is_empty() {
                    all.push(Piece::Words(rest));
                }
            }
        }
        all.push(Piece::Quote { of, text: around(&quote) });
    }
    all
}

/// The line behind its `> `.
fn quoted(line: &str) -> Option<&str> {
    line.strip_prefix("> ").or_else(|| (line.trim_end() == ">").then_some(""))
}

/// `lines` without the blank ones at both ends.
fn around(lines: &[&str]) -> String {
    let says = |line: &&str| !line.trim().is_empty();
    let from = lines.iter().position(says).unwrap_or(lines.len());
    let to = lines.iter().rposition(says).map_or(from, |last| last + 1);
    lines[from..to].join("\n")
}

/// `src/cart.js:19-24 (removed lines)`.
fn place(line: &str) -> Option<Place> {
    if line.len() > PLACE {
        return None;
    }
    let head = line.strip_suffix(')').and_then(|line| line.rsplit_once(" ("));
    let (path, numbers) = head.map_or(line, |(head, _)| head).rsplit_once(':')?;
    let (first, last) = numbers.split_once('-').unwrap_or((numbers, numbers));
    let number = |digits: &str| digits.bytes().all(|b| b.is_ascii_digit()) && !digits.is_empty();
    if path.trim().is_empty() || !number(first) || !number(last) {
        return None;
    }
    Some(Place { words: line.to_owned(), path: path.to_owned(), line: first.parse().ok() })
}

/// The beginning of a long message, and of what it quotes; `None`: it is short enough.
pub fn short(pieces: &[Piece]) -> Option<Vec<Piece>> {
    let mut cut = false;
    let mut all: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let lines = piece.text().lines().count();
        if matches!(piece, Piece::Quote { .. }) && lines > QUOTE + 1 {
            let head: Vec<&str> = piece.text().lines().take(QUOTE).collect();
            all.push(piece.with(head.join("\n") + "\n\u{2026}"));
            cut = true;
        } else {
            all.push(piece.clone());
        }
    }
    let bytes: usize = all.iter().map(|piece| piece.text().len()).sum();
    let lines: usize = all.iter().map(|piece| piece.text().lines().count()).sum();
    if bytes <= LONG && lines <= LINES {
        return cut.then_some(all);
    }
    let (mut lines, mut bytes, mut head) = (HEAD, LONG / 2, Vec::new());
    for piece in all {
        let text = piece.text();
        let first: Vec<&str> = text.lines().take(lines).collect();
        let first = first.join("\n");
        let first = prefix(&first, bytes);
        if first.len() < text.len() {
            head.push(piece.with(first.to_owned() + "\u{2026}"));
            break;
        }
        lines -= first.lines().count().min(lines);
        bytes -= first.len();
        head.push(piece);
        if lines == 0 || bytes == 0 {
            break;
        }
    }
    Some(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Piece {
        Piece::Words(text.into())
    }

    fn quote(of: Option<(&str, &str, u32)>, text: &str) -> Piece {
        let of = of.map(|(words, path, line)| Place {
            words: words.into(),
            path: path.into(),
            line: Some(line),
        });
        Piece::Quote { of, text: text.into() }
    }

    /// WHEN a message quotes lines THEN they stand apart from its words, with the file they are of
    /// where the line over them names one; what only looks like a quote stays as it was written.
    #[test]
    fn quotes_stand_apart() {
        let notes = "Notes on the changes in this folder:\n\n\
                     src/cart.js:19-20\n>   refund(id) {\n>   }\nSay which order\n\n\
                     C:/a b/mail.js:7 (removed line)\n> send()\nWhy did this go?";
        assert_eq!(
            pieces(notes),
            [
                words("Notes on the changes in this folder:"),
                quote(Some(("src/cart.js:19-20", "src/cart.js", 19)), "  refund(id) {\n  }"),
                words("Say which order"),
                quote(Some(("C:/a b/mail.js:7 (removed line)", "C:/a b/mail.js", 7)), "send()"),
                words("Why did this go?"),
            ]
        );
        let reply = "> It works now.\n>\n> All of it.\n\nReally? At 12:30:\n> yes";
        assert_eq!(
            pieces(reply),
            [
                quote(None, "It works now.\n\nAll of it."),
                words("Really? At 12:30:"),
                quote(None, "yes"),
            ]
        );
        assert_eq!(
            pieces("a >= b\n>= 5\n>\nend"),
            [words("a >= b\n>= 5"), words(">"), words("end")]
        );
    }

    /// WHEN a message is long THEN its beginning shows, and of each quote a few lines, so that what
    /// was said about them is in sight.
    #[test]
    fn a_long_message_shows_its_beginning() {
        assert_eq!(short(&pieces("one\ntwo")), None);
        let note = "a.rs:1-6\n> 1\n> 2\n> 3\n> 4\n> 5\n> 6\nShorter";
        assert_eq!(
            short(&pieces(note)),
            Some(vec![quote(Some(("a.rs:1-6", "a.rs", 1)), "1\n2\n3\n\u{2026}"), words("Shorter")])
        );
        let many = "line\n".repeat(30);
        let head = format!("{}\u{2026}", vec!["line"; 12].join("\n"));
        assert_eq!(short(&pieces(&many)), Some(vec![words(&head)]));
        let long = "\u{e4}".repeat(1000);
        assert_eq!(short(&pieces(&long)), Some(vec![words(&("\u{e4}".repeat(450) + "\u{2026}"))]));
    }
}
