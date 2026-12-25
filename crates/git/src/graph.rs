//! The lanes of a history: which column a commit sits in, and the lines its row draws.
//!
//! A lane keeps its column from the commit that opened it to the one that closes it. Free columns
//! are used again, but no lane moves sideways to close a gap. So lines stay straight, and a row goes
//! only by the rows above it: another page never changes what is on screen.

use std::collections::HashSet;
use std::fmt;

/// How many columns are ever drawn. A line that lies wholly beyond them is not kept.
pub const COLUMNS: u16 = 10;

/// How many colours the lines take in turn. The first is the current branch's own.
pub const COLOURS: u8 = 8;

/// A commit's id. A history holds thousands, so it takes no text and no allocation.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Oid {
    /// 20 (SHA-1) or 32 (SHA-256).
    len: u8,
    bytes: [u8; 32],
}

impl Oid {
    /// A full id as git prints it. `None` for anything else.
    pub fn parse(hex: &str) -> Option<Oid> {
        let (pairs, []) = hex.as_bytes().as_chunks::<2>() else { return None };
        if !matches!(pairs.len(), 20 | 32) {
            return None;
        }
        let digit = |byte: u8| (byte as char).to_digit(16);
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = (digit(*high)? * 16 + digit(*low)?) as u8;
        }
        Some(Oid { len: pairs.len() as u8, bytes })
    }

    /// The seven digits a commit is named by on screen.
    pub fn short(&self) -> String {
        self.to_string()[..7].to_owned()
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.bytes[..self.len as usize].iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self}")
    }
}

/// One commit's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Where its dot sits.
    pub column: u16,
    pub colour: u8,
    pub merge: bool,
    pub edges: Vec<Edge>,
    /// How many columns the row takes.
    pub width: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: u16,
    pub to: u16,
    pub part: Part,
    pub colour: u8,
}

/// Which part of a row's height a line takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// All of it, past the dot.
    Through,
    /// From the top to the dot.
    In,
    /// From the dot to the bottom.
    Out,
}

/// The lanes below the last row so far.
#[derive(Clone, Debug, Default)]
pub struct Graph {
    slots: Vec<Option<Slot>>,
    /// Every commit there was: a line to one of them would lead up.
    seen: HashSet<Oid>,
    /// The colour the next new line takes, if no other has it.
    next: u8,
}

/// A line on its way down to the commit it wants.
#[derive(Clone, Copy, Debug)]
struct Slot {
    want: Oid,
    colour: u8,
    /// Kept free for the current branch, whose commit has not come yet: nothing is drawn.
    silent: bool,
}

impl Graph {
    /// `head`, the commit checked out, gets the first column and a colour of its own wherever it
    /// turns up. With `changes` a row for them stands above all others ([`Self::changes`]), and the
    /// line runs down from there.
    pub fn new(head: Option<Oid>, changes: bool) -> Graph {
        let slot = head.map(|want| Slot { want, colour: 0, silent: !changes });
        Graph { slots: slot.into_iter().map(Some).collect(), seen: HashSet::new(), next: 1 }
    }

    /// The row of what is not committed yet, which stands above the first commit.
    pub fn changes(head: Option<Oid>) -> Row {
        let down = Edge { from: 0, to: 0, part: Part::Out, colour: 0 };
        let edges = head.map(|_| down).into_iter().collect();
        Row { column: 0, colour: 0, merge: false, edges, width: 1 }
    }

    /// The row of the next commit.
    pub fn push(&mut self, id: Oid, parents: &[Oid]) -> Row {
        let wants = |slot: &Option<Slot>| slot.is_some_and(|slot| slot.want == id);
        let mine: Vec<usize> = (0..self.slots.len()).filter(|&i| wants(&self.slots[i])).collect();
        let column = match mine.first() {
            Some(&column) => column,
            None => self.free(0),
        };
        let colour = match self.slots[column] {
            Some(slot) => slot.colour,
            None => self.colour(),
        };

        let mut edges = Vec::new();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(Slot { want, colour, silent }) = *slot else { continue };
            let (to, part) = if want == id { (column, Part::In) } else { (i, Part::Through) };
            if !silent {
                edges.push(edge(i, to, part, colour));
            }
            if want == id {
                *slot = None;
            }
        }

        self.seen.insert(id);
        // Wanted by another line already or not: both run down and meet at the parent, which is
        // where the branches part.
        if let Some(&first) = parents.first().filter(|first| !self.seen.contains(first)) {
            self.slots[column] = Some(Slot { want: first, colour, silent: false });
            edges.push(edge(column, column, Part::Out, colour));
        }
        for (i, &parent) in parents.iter().enumerate().skip(1) {
            if self.seen.contains(&parent) || parents[..i].contains(&parent) {
                continue;
            }
            let there = |slot: &Option<Slot>| slot.is_some_and(|slot| slot.want == parent);
            let to = self.slots.iter().position(there).unwrap_or_else(|| {
                let colour = self.colour();
                let to = self.free(column + 1);
                self.slots[to] = Some(Slot { want: parent, colour, silent: false });
                to
            });
            let Some(slot) = &mut self.slots[to] else { continue };
            // A line runs there from here on, whoever waited for the commit before.
            slot.silent = false;
            edges.push(edge(column, to, Part::Out, slot.colour));
        }

        while self.slots.last().is_some_and(Option::is_none) {
            self.slots.pop();
        }
        let widest = edges.iter().map(|edge| edge.from.max(edge.to)).max().unwrap_or(0);
        let column = column as u16;
        edges.retain(|edge| edge.from.min(edge.to) < COLUMNS);
        Row { column, colour, merge: parents.len() > 1, edges, width: widest.max(column) + 1 }
    }

    /// A column no line is in: the first from `right` on, else any, else a new one.
    fn free(&mut self, right: usize) -> usize {
        let is_free = |i: &usize| self.slots[*i].is_none();
        let len = self.slots.len();
        (right..len).find(is_free).or_else(|| (0..len).find(is_free)).unwrap_or_else(|| {
            self.slots.push(None);
            len
        })
    }

    /// The colour of a new line: the next in turn that no line has just now, else simply the next.
    fn colour(&mut self) -> u8 {
        let after = |colour: u8| if colour + 1 < COLOURS { colour + 1 } else { 1 };
        let used = |colour: u8| self.slots.iter().flatten().any(|slot| slot.colour == colour);
        let mut colour = self.next;
        for _ in 1..COLOURS {
            if !used(colour) {
                break;
            }
            colour = after(colour);
        }
        self.next = after(colour);
        colour
    }
}

fn edge(from: usize, to: usize, part: Part, colour: u8) -> Edge {
    Edge { from: from as u16, to: to as u16, part, colour }
}

#[cfg(test)]
mod tests {
    use super::Part::*;
    use super::*;

    /// A commit named by a letter.
    fn oid(name: char) -> Oid {
        Oid::parse(&format!("{:040x}", name as u32)).unwrap()
    }

    /// The rows of `m ab, b c, …`: each commit with its parents.
    fn rows(graph: &mut Graph, commits: &str) -> Vec<Row> {
        let push = |commit: &str| {
            let (id, parents) = commit.trim().split_once(' ').unwrap_or((commit.trim(), ""));
            let parents: Vec<Oid> = parents.chars().map(oid).collect();
            graph.push(oid(id.chars().next().unwrap()), &parents)
        };
        commits.split(',').map(push).collect()
    }

    /// The columns of the dots.
    fn columns(rows: &[Row]) -> Vec<u16> {
        rows.iter().map(|row| row.column).collect()
    }

    /// Each line of a row, without its colour.
    fn lines(row: &Row) -> Vec<(Part, u16, u16)> {
        row.edges.iter().map(|edge| (edge.part, edge.from, edge.to)).collect()
    }

    #[test]
    fn an_id_reads_and_prints_as_git_writes_it() {
        for hex in ["0123456789abcdef0123456789abcdef01234567", &"f0".repeat(32)] {
            let id = Oid::parse(hex).unwrap();
            assert_eq!((id.to_string().as_str(), id.short().as_str()), (hex, &hex[..7]));
        }
        for no in ["", "HEAD", "0123", &"g".repeat(40), &"a".repeat(41), &"\u{e9}".repeat(20)] {
            assert_eq!(Oid::parse(no), None, "{no}");
        }
    }

    /// `m` merges `b` into `a`, both from `c`.
    #[test]
    fn a_merged_branch_leaves_and_comes_back() {
        let mut graph = Graph::new(Some(oid('m')), false);
        let rows = rows(&mut graph, "m ab, b c, a c, c");
        assert_eq!(columns(&rows), [0, 1, 0, 0]);
        assert_eq!(lines(&rows[0]), [(Out, 0, 0), (Out, 0, 1)]);
        assert_eq!(lines(&rows[1]), [(Through, 0, 0), (In, 1, 1), (Out, 1, 1)]);
        assert_eq!(lines(&rows[2]), [(In, 0, 0), (Through, 1, 1), (Out, 0, 0)]);
        assert_eq!(lines(&rows[3]), [(In, 0, 0), (In, 1, 0)]);
        assert_eq!(rows.iter().map(|row| row.width).collect::<Vec<_>>(), [2, 2, 2, 2]);
        assert_eq!(rows.iter().map(|row| row.colour).collect::<Vec<_>>(), [0, 1, 0, 0]);
        assert_eq!(
            rows.iter().map(|row| row.merge).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        assert!(graph.slots.is_empty());
    }

    #[test]
    fn a_merge_of_three_opens_two_lines_of_their_own_colours() {
        let mut graph = Graph::new(Some(oid('m')), false);
        // Named twice, a parent still gets one line.
        let rows = rows(&mut graph, "m abcb, c r, b r, a r, r");
        assert_eq!(lines(&rows[0]), [(Out, 0, 0), (Out, 0, 1), (Out, 0, 2)]);
        assert_eq!(rows[0].edges.iter().map(|edge| edge.colour).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(columns(&rows), [0, 2, 1, 0, 0]);
        assert_eq!(lines(&rows[4]), [(In, 0, 0), (In, 1, 0), (In, 2, 0)]);
    }

    /// The current branch is the leftmost line and its colour is its own, however many others have
    /// newer commits. Its column is empty until it begins.
    #[test]
    fn the_current_branch_is_always_the_first_line() {
        let mut graph = Graph::new(Some(oid('h')), false);
        let list = "x y, y p, h p, p";
        let found = rows(&mut graph, list);
        assert_eq!(columns(&found), [1, 1, 0, 0]);
        assert_eq!(lines(&found[0]), [(Out, 1, 1)], "nothing is drawn above it");
        assert_eq!((found[0].colour, found[2].colour, found[3].colour), (1, 0, 0));
        assert_eq!(lines(&found[2]), [(Through, 1, 1), (Out, 0, 0)]);

        // With changes there is a row above, and the line comes down from it.
        assert_eq!(lines(&Graph::changes(Some(oid('h')))), [(Out, 0, 0)]);
        assert_eq!(lines(&Graph::changes(None)), [], "no commit yet");
        let found = rows(&mut Graph::new(Some(oid('h')), true), list);
        assert_eq!(lines(&found[0]), [(Through, 0, 0), (Out, 1, 1)]);
        assert_eq!(lines(&found[2]), [(In, 0, 0), (Through, 1, 1), (Out, 0, 0)]);

        // A line of another branch that comes to it from the first row on is drawn.
        let found = rows(&mut Graph::new(Some(oid('h')), false), "m xh, x h, h");
        assert_eq!(lines(&found[0]), [(Out, 1, 1), (Out, 1, 0)]);
        assert_eq!(lines(&found[1]), [(Through, 0, 0), (In, 1, 1), (Out, 1, 1)]);
    }

    #[test]
    fn two_branches_meet_at_the_commit_they_come_from() {
        let mut graph = Graph::new(Some(oid('a')), false);
        let rows = rows(&mut graph, "a p, b p, p q, q");
        assert_eq!(columns(&rows), [0, 1, 0, 0]);
        assert_eq!(lines(&rows[2]), [(In, 0, 0), (In, 1, 0), (Out, 0, 0)]);
        assert_eq!(lines(&rows[3]), [(In, 0, 0)]);
    }

    /// Two branches that merged each other: no commit is drawn twice, and every line ends.
    #[test]
    fn a_criss_cross_ends_every_line() {
        let mut graph = Graph::new(Some(oid('m')), false);
        let rows = rows(&mut graph, "m ab, a xy, b yx, x r, y r, r");
        assert_eq!(columns(&rows), [0, 0, 1, 0, 1, 0]);
        // `b` goes on in its own column and joins the line that waits for `x` already.
        assert_eq!(
            lines(&rows[2]),
            [(Through, 0, 0), (In, 1, 1), (Through, 2, 2), (Out, 1, 1), (Out, 1, 0)]
        );
        assert_eq!(lines(&rows[4]), [(Through, 0, 0), (In, 1, 1), (In, 2, 1), (Out, 1, 1)]);
        assert!(graph.slots.is_empty());
    }

    /// Ordered by date alone a parent can come before its child: no line leads up.
    #[test]
    fn a_parent_above_its_child_gets_no_line() {
        let mut graph = Graph::new(Some(oid('p')), false);
        let rows = rows(&mut graph, "p, c p, m cp");
        assert_eq!(lines(&rows[1]), []);
        assert_eq!(lines(&rows[2]), []);
        assert!(graph.slots.is_empty());
    }

    #[test]
    fn a_line_out_of_sight_is_not_kept_and_a_colour_is_not_taken_twice_while_one_is_free() {
        let mut graph = Graph::new(Some(oid('A')), false);
        let tips: Vec<String> =
            ('A'..'M').map(|tip| format!("{tip} {}", tip.to_lowercase())).collect();
        let rows = rows(&mut graph, &tips.join(","));
        let colours: Vec<u8> = rows.iter().map(|row| row.colour).collect();
        assert_eq!(colours, [0, 1, 2, 3, 4, 5, 6, 7, 1, 2, 3, 4]);
        let last = &rows[11];
        assert_eq!((last.column, last.width), (11, 12));
        assert_eq!(last.edges.len(), 10, "{:?}", last.edges);

        // The first line ends, so its colour and column are free again, and the next takes the
        // column; the colour goes on in turn.
        let mut graph = Graph::new(Some(oid('h')), false);
        let rows = self::rows(&mut graph, "a x, x, b y, y, h");
        assert_eq!(columns(&rows), [1, 1, 1, 1, 0]);
        assert_eq!(rows.iter().map(|row| row.colour).collect::<Vec<_>>(), [1, 1, 2, 2, 0]);
    }

    /// A page more changes no row above it.
    #[test]
    fn pages_give_the_rows_one_go_gives() {
        let list = "m ab, b cd, a c, d e, x e, c e, e f, f";
        let whole = rows(&mut Graph::new(Some(oid('m')), true), list);
        let mut graph = Graph::new(Some(oid('m')), true);
        let paged: Vec<Row> = list.split(',').flat_map(|one| rows(&mut graph, one)).collect();
        assert_eq!(paged, whole);
    }
}
