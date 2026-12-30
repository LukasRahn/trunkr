//! A cap on zero-width characters (#506). alacritty puts each one on the cell before the cursor
//! (`push_zerowidth`, no limit), so a stream of U+0301 would grow one cell until the app is out of
//! memory, every pane with it. The reader drops them before the parser sees them: at most
//! [`MAX_MARKS`] may follow a character, and only directly. After anything else (an escape, a
//! control) a mark is dropped: a colour change or a cursor move back between two runs would pile
//! both onto one cell. So it is after a wide character while a program turned wrapping off: at
//! the last column alacritty does not write one then, and its marks would go on the cell before.
//! The frame draws no marks, so a dropped one is missed only in copied text.
//!
//! It reads every escape sequence, so it also sees when a program turns the Kitty keyboard protocol
//! on (#1153), and caps how often: alacritty panics at the 4096th it is to remember.

use unicode_width::UnicodeWidthChar;

/// Zero-width characters kept after one character.
pub(crate) const MAX_MARKS: u8 = 32;

const ESC: u8 = 0x1b;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// How often a program may push flags of the Kitty keyboard protocol (`CSI > flags u`) until the
/// terminal forgot them all ([`MarkCap::no_pushes`]); more are dropped.
pub(crate) const MAX_PUSHES: u16 = 2000;

/// The bytes of a CSI looked at for DECRST 7; a longer one counts as turning wrapping off.
const CSI_KEPT: usize = 64;

/// Where vte's parser is, as far as a mark is concerned (its states, coarser). Only ESC leaves
/// `Ground`, as in vte, and no state returns to it sooner than vte's does: a character read in
/// `Ground` is one vte prints.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum State {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    Osc,
    /// DCS, SOS, PM, APC. vte also ends a DCS at a raw 0x9C; this waits for ESC, CAN or SUB.
    Str,
}

#[derive(Default)]
pub(crate) struct MarkCap {
    state: State,
    /// Marks that may still follow.
    room: u8,
    /// The last character vte printed may be a mark, which a REP (`CSI n b`) repeats n times.
    last_mark: bool,
    /// The start of a character a read ended inside.
    partial: Vec<u8>,
    /// A program may have turned wrapping off (`CSI ? 7 l`).
    nowrap: bool,
    /// The CSI read so far, after its `[`: at most [`CSI_KEPT`] bytes.
    csi: Vec<u8>,
    /// A program turned the Kitty keyboard protocol on, or changed it.
    asked: bool,
    /// How often one pushed its flags.
    pushes: u16,
    /// The next character printed is a prompt's first, tagged as one ([`Self::tag_one`]).
    tagged: bool,
}

/// Ends the link the parser has open.
pub(crate) const NO_LINK: &[u8] = b"\x1b]8;;\x07";

impl MarkCap {
    /// Whether a program asked for the Kitty keyboard protocol since the last call.
    pub(crate) fn take_asked(&mut self) -> bool {
        std::mem::take(&mut self.asked)
    }

    /// A tag (`crate::notes`) is open for the parser: it is for the next character printed alone.
    pub(crate) fn tag_one(&mut self, tagged: bool) {
        self.tagged = tagged;
    }

    /// A character was printed: a tag on it alone ends.
    fn printed(&mut self, out: &mut Vec<u8>) {
        if std::mem::take(&mut self.tagged) {
            out.extend_from_slice(NO_LINK);
        }
    }

    /// How often flags of it were pushed since the terminal forgot them all.
    pub(crate) fn pushes(&self) -> u16 {
        self.pushes
    }

    /// The terminal forgot them all.
    pub(crate) fn no_pushes(&mut self) {
        self.pushes = 0;
    }

    /// `bytes` as the parser is to get them, onto `out`.
    pub(crate) fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for &b in bytes {
            let decoding = matches!(self.state, State::Ground | State::Str);
            if decoding && b >= 0x80 {
                // A byte that cannot go on the character before ends it: that one goes as it is.
                if b & 0xc0 != 0x80 {
                    self.flush(out);
                }
                self.partial.push(b);
                match std::str::from_utf8(&self.partial) {
                    Ok(s) => {
                        let c = s.chars().next().unwrap_or_default();
                        if self.keeps(c) {
                            out.extend_from_slice(&self.partial);
                            // Its marks may still follow: they go on its cell, tag or none.
                            if self.state == State::Ground && self.room == MAX_MARKS {
                                self.printed(out);
                            }
                        }
                        self.partial.clear();
                    }
                    Err(e) if e.error_len().is_none() => {}
                    Err(_) => self.flush(out),
                }
                continue;
            }
            self.flush(out);
            self.room = 0;
            let mut b = b;
            let mut printed = false;
            match (self.state, b) {
                (_, CAN | SUB) if self.state != State::Ground => self.state = State::Ground,
                (_, ESC) => self.state = State::Escape,
                (State::Ground, 0x20..=0x7e) => {
                    self.room = MAX_MARKS;
                    self.last_mark = false;
                    printed = true;
                }
                // vte prints DEL, which alacritty then ignores.
                (State::Ground, 0x7f) => self.last_mark = false,
                (State::Escape, 0x20..=0x2f) => self.state = State::EscapeIntermediate,
                (State::Escape, b'P' | b'X' | b'^' | b'_') => self.state = State::Str,
                (State::Escape, b'[') => {
                    self.state = State::Csi;
                    self.csi.clear();
                }
                // RIS: wrapping is on again.
                (State::Escape, b'c') => {
                    self.nowrap = false;
                    self.state = State::Ground;
                }
                (State::Escape, b']') => self.state = State::Osc,
                (State::Escape | State::EscapeIntermediate, 0x30..=0x7e) => {
                    self.state = State::Ground
                }
                (State::Csi, 0x40..=0x7e) => {
                    match b {
                        // A REP of a mark would put thousands on one cell: a CAN ends it unrun.
                        b'b' if self.last_mark => b = CAN,
                        b'l' if self.may_end_wrapping() => self.nowrap = true,
                        // Only the exact DECSET 7: vte ignores some CSIs (too many parameters).
                        b'h' if self.csi == b"?7" => self.nowrap = false,
                        b'u' if self.may_be(b'>') && self.pushes >= MAX_PUSHES => b = CAN,
                        b'u' if self.may_be(b'>') => {
                            self.asked = true;
                            self.pushes += 1;
                        }
                        b'u' if self.may_be(b'=') => self.asked = true,
                        _ => {}
                    }
                    self.state = State::Ground;
                }
                (State::Csi, _) if self.csi.len() < CSI_KEPT => self.csi.push(b),
                (State::Osc, 0x07) => self.state = State::Ground,
                _ => {}
            }
            out.push(b);
            if printed {
                self.printed(out);
            }
        }
    }

    /// Whether character `c`, read whole, goes on to the parser.
    fn keeps(&mut self, c: char) -> bool {
        let mark = c.width() == Some(0);
        if self.state == State::Str {
            // Not printed (unless vte's DCS ended at a 0x9C): a mark there is never needed.
            return !mark;
        }
        match c {
            // C1 controls: vte runs them, it prints nothing.
            '\u{80}'..='\u{9f}' => self.room = 0,
            _ if mark => {
                if self.room == 0 {
                    return false;
                }
                self.room -= 1;
                self.last_mark = true;
            }
            _ => {
                // Written into a cell of its own, which its marks then go on.
                let fresh = match c.width() {
                    Some(1) => true,
                    Some(_) => !self.nowrap,
                    None => false,
                };
                self.room = if fresh { MAX_MARKS } else { 0 };
                self.last_mark = false;
            }
        }
        true
    }

    /// Whether the CSI just ended by `l` may be DECRST 7 (`CSI ? 7 l`, among other modes too):
    /// any `?` and a 7 among its numbers, as vte reads them, or too long to tell.
    fn may_end_wrapping(&self) -> bool {
        let number = |d: &[u8]| {
            d.iter().fold(0u16, |n, c| n.saturating_mul(10).saturating_add(u16::from(c - b'0')))
        };
        let mut numbers = self.csi.split(|b| !b.is_ascii_digit()).filter(|d| !d.is_empty());
        self.csi.contains(&b'?') && (self.csi.len() >= CSI_KEPT || numbers.any(|d| number(d) == 7))
    }

    /// Whether the CSI just ended may have the private `marker`: it is in it, behind whatever
    /// controls vte runs on the way, or it is too long to tell.
    fn may_be(&self, marker: u8) -> bool {
        self.csi.contains(&marker) || self.csi.len() >= CSI_KEPT
    }

    /// The start of a character that is no character: to the parser as it is (vte draws a
    /// replacement character, or runs a lone byte as a C1 control).
    fn flush(&mut self, out: &mut Vec<u8>) {
        if !self.partial.is_empty() {
            out.append(&mut self.partial);
            self.room = 0;
        }
    }
}
