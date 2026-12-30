//! Finds the OSCs a pane reads itself in its raw pty output: the Pulse lines (OSC 777), a program's
//! own status (OSC 7501, [`crate::program`]), and the clipboard writes (OSC 52) and folder reports
//! (OSC 7) the terminal answers by its own rules rather than alacritty's. Framed as xterm's parser
//! frames an OSC: `ESC ]`, then everything up to BEL or the next ESC (`ESC \` is the usual end).
//! CAN and SUB abort it; other C0 controls inside it are dropped. Works across reads, since a line
//! can arrive in two. Any other OSC is skipped as soon as its first bytes rule out every wanted
//! one, so it is never collected. An OSC of any number that runs past [`OSC_MAX`] (a title past
//! [`TITLE_MAX`]) is aborted, and [`OscScanner::cuts`] says where, so the terminal's own parser
//! (which keeps every byte of an OSC) gets a CAN there too. A link's address (OSC 8) is left out of
//! what that parser gets, which would keep it whole in every cell: it comes as a [`Note`] instead,
//! as a shell's marks around its commands do (OSC 133).

use std::ops::Range;

use trunkr_core::links::can_be_named;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// Ends an OSC without its end: what the terminal's parser gets where one ran past its cap.
pub const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// The OSCs collected, each with the most bytes it may have (its prefix included); a longer one is
/// skipped, not collected. A Pulse line is no line of ours past 64 KiB (the hook's stay under
/// 16 KiB), which keeps a flood of forged ones small; OSC 52 and 7 get xterm.js's `PAYLOAD_LIMIT`,
/// OSC 7501 its spec's limit (without `ESC ]` and its end).
const WANTED: [(&[u8], usize); 6] = [
    (b"777;", 64 * 1024),
    (b"7501;", crate::program::REPORT_MAX - 4),
    (b"52;", OSC_MAX),
    (b"7;", OSC_MAX),
    (LINK, LINK_MAX),
    (MARK, 256),
];

/// A link a program names itself: `8;<params>;<address>`, an empty address ends it.
const LINK: &[u8] = b"8;";
/// A shell's mark around its commands: `133;A` where a prompt begins, `133;D;<code>` where a
/// command ended.
const MARK: &[u8] = b"133;";

/// The most bytes a link's OSC may have: an address of 2,083 (what browsers take) and its
/// parameters. A longer one is no link.
const LINK_MAX: usize = 2_600;

/// The most bytes any OSC may have (its number included, the controls dropped inside it not):
/// xterm.js's `PAYLOAD_LIMIT`. One that never ends, from a program or a server streaming text
/// after `ESC ] 0 ;`, would otherwise grow alacritty's parser until the app dies.
pub const OSC_MAX: usize = 10_000_000;

/// The most bytes a title may have (OSC 0 and 2, and every OSC whose number starts so): alacritty
/// copies the title each time a program pushes it (`CSI 22 t`, 4096 deep), so 4096 pushes of one
/// at [`OSC_MAX`] would ask for 41 GB and end the app. At this cap they take 16 MiB.
pub const TITLE_MAX: usize = 4 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osc {
    pub number: u16,
    /// Everything after `<number>;`, invalid UTF-8 replaced. Untrusted, like all output.
    pub payload: String,
}

/// Where the terminal's own parser gets something else than the bytes as they came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cut {
    /// A [`CAN`] before this byte: an OSC ran past its cap.
    Abort(usize),
    /// Not these bytes: a link's, after the number that makes it one. What is left of the
    /// sequence says nothing.
    Link(Range<usize>),
    /// Before this byte, an OSC's end: what that OSC said.
    Note(usize, Note),
}

/// What an OSC says of the text around it, for the terminal to keep in its own form. Untrusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The text from here on leads to this web or file address; `None`: to none.
    Link(Option<String>),
    /// A shell's prompt begins here.
    Prompt,
    /// The last prompt's command ended, with this code where the shell says one.
    Done(Option<i32>),
}

impl Note {
    /// What the ended OSC `number` with `payload` says, if it is one of these.
    fn read(osc: &Osc) -> Option<Note> {
        match osc.number {
            8 => {
                let url = osc.payload.split_once(';').map(|(_, url)| url);
                Some(Note::Link(url.filter(|url| can_be_named(url)).map(str::to_owned)))
            }
            133 => {
                let mut parts = osc.payload.split(';');
                match parts.next()? {
                    // A second line's prompt, or one at the right, begins no command.
                    "A" if parts.any(|p| matches!(p, "k=s" | "k=c" | "k=r")) => None,
                    "A" => Some(Note::Prompt),
                    "D" => Some(Note::Done(parts.next().and_then(|code| code.parse().ok()))),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// One per pane, fed every chunk the pty delivers.
#[derive(Default)]
pub struct OscScanner {
    state: State,
    buf: Vec<u8>,
    /// The bytes of the OSC under way, collected or not.
    len: usize,
    cuts: Vec<Cut>,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    /// An OSC that is none of [`WANTED`] or past its cap, ignored up to its end (or [`OSC_MAX`]).
    Skip,
}

impl OscScanner {
    /// Every OSC 777, 7501, 52 and 7 that ends in `bytes`, in order. A Pulse line's payload (what
    /// follows `777;`) is for [`crate::parse_pulse_osc`]. An OSC 8 or 133 is a [`Cut::Note`].
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Osc> {
        let mut out = Vec::new();
        self.cuts.clear();
        for (i, &b) in bytes.iter().enumerate() {
            self.state = match (self.state, b) {
                (State::Osc, BEL | ESC) => {
                    if let Some(osc) = self.take() {
                        match Note::read(&osc) {
                            Some(note) => self.cuts.push(Cut::Note(i, note)),
                            None if matches!(osc.number, 8 | 133) => {}
                            None => out.push(osc),
                        }
                    }
                    if b == ESC { State::Esc } else { State::Ground }
                }
                (State::Skip, BEL | ESC) => {
                    // An address too long to take: what follows is not the last link's either.
                    if self.buf.starts_with(LINK) {
                        self.cuts.push(Cut::Note(i, Note::Link(None)));
                    }
                    if b == ESC { State::Esc } else { State::Ground }
                }
                (State::Osc | State::Skip, CAN | SUB) => State::Ground,
                (State::Osc | State::Skip, 0..=0x1f) => self.state,
                // As if a CAN came before this byte, which is plain output then.
                (State::Osc | State::Skip, _) if self.len == self.max() => {
                    self.cuts.push(Cut::Abort(i));
                    State::Ground
                }
                (State::Osc, _) => {
                    self.len += 1;
                    self.buf.push(b);
                    if self.len > 1 && self.buf[0] == b'8' {
                        self.leave_out(i);
                    }
                    if self.may_be_wanted() { State::Osc } else { State::Skip }
                }
                (State::Skip, _) => {
                    self.len += 1;
                    if self.buf[0] == b'8' {
                        self.leave_out(i);
                    }
                    State::Skip
                }
                (_, ESC) => State::Esc,
                (State::Esc, b']') => {
                    self.buf.clear();
                    self.len = 0;
                    State::Osc
                }
                // vte stays in its escape state on these, so a `]` after them still opens an OSC.
                (State::Esc, 0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f..=0xff) => State::Esc,
                _ => State::Ground,
            };
        }
        out
    }

    /// What the terminal's parser is to get otherwise of the last [`Self::feed`]'s bytes, in
    /// order.
    pub fn cuts(&self) -> &[Cut] {
        &self.cuts
    }

    /// Byte `i` of a link: one more of its [`Cut::Link`], or the first of a new one.
    fn leave_out(&mut self, i: usize) {
        match self.cuts.last_mut() {
            Some(Cut::Link(bytes)) if bytes.end == i => bytes.end += 1,
            _ => self.cuts.push(Cut::Link(i..i + 1)),
        }
    }

    /// The most bytes the OSC under way may have. Its first byte is in `buf` as long as it lasts:
    /// a `0` or `2` rules out every one of [`WANTED`] at once.
    fn max(&self) -> usize {
        if matches!(self.buf.first(), Some(b'0' | b'2')) { TITLE_MAX } else { OSC_MAX }
    }

    /// Whether the bytes collected so far can still be one of [`WANTED`], within its cap.
    fn may_be_wanted(&self) -> bool {
        let buf = self.buf.as_slice();
        WANTED.iter().any(|&(prefix, max)| {
            if buf.len() <= prefix.len() {
                prefix.starts_with(buf)
            } else {
                buf.starts_with(prefix) && buf.len() <= max
            }
        })
    }

    /// The collected OSC, if it is one of [`WANTED`].
    fn take(&self) -> Option<Osc> {
        let (prefix, _) = WANTED.iter().find(|(prefix, _)| self.buf.starts_with(prefix))?;
        let number = std::str::from_utf8(&prefix[..prefix.len() - 1]).ok()?.parse().ok()?;
        let payload = String::from_utf8_lossy(&self.buf[prefix.len()..]).into_owned();
        Some(Osc { number, payload })
    }
}

#[cfg(test)]
mod tests {
    use super::{Cut, Note, OSC_MAX, Osc, OscScanner, TITLE_MAX, WANTED};
    use crate::{Key, PULSE_PREFIX, parse_pulse_osc};

    const SHELL: &str = r#"{"k":"shell","label":"Shell"}"#;
    const DONE: &str = r#"{"k":"done"}"#;

    /// The payload of a line of ours that says `state`.
    fn ours(state: &str) -> String {
        format!("{PULSE_PREFIX}{state}")
    }

    /// What the hook's `buildSequence` writes for it.
    fn line(state: &str) -> Vec<u8> {
        format!("\x1b]777;{}\x07", ours(state)).into_bytes()
    }

    fn osc(number: u16, payload: &str) -> Osc {
        Osc { number, payload: payload.into() }
    }

    fn scan(chunks: &[&[u8]]) -> Vec<Osc> {
        let mut s = OscScanner::default();
        chunks.iter().flat_map(|c| s.feed(c)).collect()
    }

    /// The Pulse lines' payloads in `chunks`.
    fn lines(chunks: &[&[u8]]) -> Vec<String> {
        scan(chunks).into_iter().filter(|o| o.number == 777).map(|o| o.payload).collect()
    }

    #[test]
    fn finds_a_line_between_output() {
        let line = line(SHELL);
        let parts: [&[u8]; 3] = [b"$ claude\r\n", &line, b"\x1b[32mok\x1b[0m"];
        assert_eq!(lines(&[parts.concat().as_slice()]), [ours(SHELL)]);
        assert_eq!(parse_pulse_osc(&ours(SHELL)).unwrap().key, Some(Key::Shell));
    }

    #[test]
    fn a_line_split_anywhere_is_still_found_once() {
        let line = line(SHELL);
        for at in 0..=line.len() {
            let (a, b) = line.split_at(at);
            assert_eq!(lines(&[a, b]), [ours(SHELL)], "split at {at}");
        }
        let bytes: Vec<&[u8]> = line.chunks(1).collect();
        assert_eq!(lines(&bytes), [ours(SHELL)]);
    }

    #[test]
    fn st_ends_a_line_as_well_as_bel() {
        let st = format!("\x1b]777;{}\x1b\\after", ours("{}"));
        assert_eq!(lines(&[st.as_bytes()]), [ours("{}")]);
        // Any ESC ends it in xterm; what follows is a new sequence.
        assert_eq!(lines(&[b"\x1b]777;a\x1b]777;b\x07"]), ["a", "b"]);
    }

    #[test]
    fn several_lines_in_one_read_come_out_in_order() {
        let two = [line(SHELL), line(DONE)].concat();
        assert_eq!(lines(&[two.as_slice()]), [ours(SHELL), ours(DONE)]);
    }

    #[test]
    fn finds_osc_52_and_7_ended_by_bel_or_st() {
        let out = scan(&[b"ab\x1b]52;c;aGk=\x07cd\x1b]7;file:///C:/x\x1b\\ef"]);
        assert_eq!(out, [osc(52, "c;aGk="), osc(7, "file:///C:/x")]);
        assert_eq!(scan(&[b"\x1b]5", b"2;c;", b"aGk=\x07"]), [osc(52, "c;aGk=")]);
    }

    /// #759: a program's status, split anywhere; one past the spec's limit is skipped.
    #[test]
    fn finds_osc_7501_and_skips_one_past_its_limit() {
        let out = scan(&[b"\x1b]75", b"01;state=blocked:kind=permission\x1b\\x\x1b]7501;?\x07"]);
        assert_eq!(out, [osc(7501, "state=blocked:kind=permission"), osc(7501, "?")]);
        let room = crate::program::REPORT_MAX - "\x1b]7501;\x1b\\".len();
        let report =
            |n: usize| [b"\x1b]7501;".to_vec(), vec![b'a'; n], b"\x1b\\".to_vec()].concat();
        assert_eq!(scan(&[report(room).as_slice()]).len(), 1);
        assert!(scan(&[report(room + 1).as_slice()]).is_empty());
    }

    #[test]
    fn ignores_other_oscs_and_look_alikes() {
        let other: [&[u8]; 7] = [
            b"\x1b]0;title 777;x\x07",
            b"\x1b]7777;x;{}\x07",
            b"\x1b]1777;x;{}\x07",
            b"\x1b]70;x\x07",
            b"\x1b]8;;https://example.com\x07",
            b"]777;x;{}\x07",
            b"\x1b[777;x;{}\x07",
        ];
        for bytes in other {
            assert!(scan(&[bytes]).is_empty(), "{}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn an_osc_of_another_number_is_never_collected() {
        let mut s = OscScanner::default();
        s.feed(b"\x1b]0;");
        assert!(s.buf.len() <= 2, "ruled out at its second byte");
        let title = vec![b'x'; 100_000];
        assert!(s.feed(&title).is_empty());
        assert!(s.buf.len() <= 2, "the title is not collected");
        assert_eq!(s.feed(b"\x07\x1b]7;file:///x\x07"), [osc(7, "file:///x")]);
    }

    #[test]
    fn can_and_sub_abort_and_other_controls_are_dropped() {
        assert!(scan(&[b"\x1b]777;x;{}\x18\x07"]).is_empty());
        assert!(scan(&[b"\x1b]52;c;aGk=\x1a\x07"]).is_empty());
        assert_eq!(lines(&[b"\x1b]777;a\r\nb;{}\x07"]), ["ab;{}"]);
        assert_eq!(scan(&[b"\x1b]52;c;a\nG\rk=\x07"]), [osc(52, "c;aGk=")]);
    }

    #[test]
    fn an_unterminated_line_waits_for_its_end() {
        let mut s = OscScanner::default();
        assert!(s.feed(b"\x1b]777;x;{\"k\":").is_empty());
        assert!(s.feed(b"\"done\"}").is_empty());
        assert_eq!(s.feed(b"\x07"), [osc(777, "x;{\"k\":\"done\"}")]);
    }

    #[test]
    fn an_overlong_osc_is_skipped_and_the_next_one_still_counts() {
        // A Pulse line past its 64 KiB; an OSC 52 of the same size is still taken.
        let (_, max) = WANTED[0];
        let mut s = OscScanner::default();
        let mut long = b"\x1b]777;x;".to_vec();
        long.resize(max + 10, b'x');
        assert!(s.feed(&long).is_empty());
        assert!(s.feed(b"\x07").is_empty());
        assert_eq!(s.feed(&line(SHELL)), [osc(777, &ours(SHELL))]);
        let mut copy = b"\x1b]52;c;".to_vec();
        copy.resize(max + 10, b'A');
        copy.push(0x07);
        assert_eq!(s.feed(&copy).len(), 1);
    }

    #[test]
    fn an_osc_that_never_ends_is_aborted_at_the_cap() {
        // A link (`8`) has cuts before that too: its bytes, left out.
        for number in *b"89" {
            let aborts = |s: &OscScanner| -> Vec<Cut> {
                s.cuts().iter().filter(|cut| matches!(cut, Cut::Abort(_))).cloned().collect()
            };
            let mut s = OscScanner::default();
            // `8;;` and what follows fill it to the byte; the controls inside do not count.
            assert!(s.feed(&[0x1b, b']', number, b';', b';', b'\r', b'\n']).is_empty());
            let link = vec![b'x'; 64 * 1024];
            let mut left = OSC_MAX - 3;
            while left > 0 {
                let n = left.min(link.len());
                s.feed(&link[..n]);
                assert_eq!(aborts(&s), []);
                left -= n;
            }
            assert!(s.feed(b"ab\x07").is_empty());
            assert_eq!(s.cuts(), [Cut::Abort(0)], "before the byte past the cap");
            // Plain output since: the BEL ended nothing, the next OSC is found.
            assert_eq!(s.feed(b"\x1b]7;file:///x\x07"), [osc(7, "file:///x")]);
            assert!(s.cuts().is_empty(), "cleared by the next feed");
        }
    }

    /// Whatever way a link comes in, its number and its end are all that is left of it.
    #[test]
    fn a_link_is_left_out_but_for_its_number_and_its_end() {
        let left = |chunks: &[&[u8]]| -> Vec<u8> {
            let mut s = OscScanner::default();
            let mut out = Vec::new();
            for chunk in chunks {
                s.feed(chunk);
                let mut from = 0;
                for cut in s.cuts() {
                    match cut {
                        Cut::Link(bytes) => {
                            out.extend_from_slice(&chunk[from..bytes.start]);
                            from = bytes.end;
                        }
                        Cut::Note(..) => {}
                        Cut::Abort(_) => panic!("{cut:?}"),
                    }
                }
                out.extend_from_slice(&chunk[from..]);
            }
            out
        };
        let link = b"a\x1b]8;id=1;https://x.test\x1b\\b\x1b]8;;\x07c\x1b]0;8;t\x07";
        let rest = b"a\x1b]8\x1b\\b\x1b]8\x07c\x1b]0;8;t\x07";
        assert_eq!(left(&[link]), rest);
        let bytes: Vec<&[u8]> = link.chunks(1).collect();
        assert_eq!(left(&bytes), rest, "byte by byte");
        assert_eq!(left(&[b"a\x1b]8;;https://x"]), b"a\x1b]8", "one that never ends");
    }

    /// What the notes in `chunks` say, in order.
    fn notes(chunks: &[&[u8]]) -> Vec<Note> {
        let mut s = OscScanner::default();
        let mut out = Vec::new();
        for chunk in chunks {
            assert!(s.feed(chunk).is_empty(), "no OSC for the pane");
            out.extend(s.cuts().iter().filter_map(|cut| match cut {
                Cut::Note(_, note) => Some(note.clone()),
                _ => None,
            }));
        }
        out
    }

    #[test]
    fn a_links_address_comes_as_a_note_and_its_end_too() {
        let link = |url: &str| Note::Link(Some(url.to_owned()));
        let out = b"\x1b]8;id=1;https://x.test/a;b\x1b\\here\x1b]8;;\x07";
        let want = [link("https://x.test/a;b"), Note::Link(None)];
        assert_eq!(notes(&[out]), want);
        let bytes: Vec<&[u8]> = out.chunks(1).collect();
        assert_eq!(notes(&bytes), want, "byte by byte");
        assert_eq!(notes(&[b"\x1b]8;;file:///C:/a%20b.txt\x07"]), [link("file:///C:/a%20b.txt")]);
        // Another scheme, a control, no address at all: the text leads nowhere.
        for none in [&b"javascript:x"[..], b"ssh://host", b"https://x\xc2\x9b", b"https://", b""] {
            let osc = [&b"\x1b]8;;"[..], none, b"\x07"].concat();
            assert_eq!(notes(&[&osc]), [Note::Link(None)], "{}", String::from_utf8_lossy(none));
        }
        // One too long ends the link before it.
        let long = [&b"\x1b]8;;https://x/"[..], &vec![b'y'; super::LINK_MAX], b"\x07"].concat();
        assert_eq!(notes(&[&long]), [Note::Link(None)]);
    }

    #[test]
    fn a_shells_marks_come_as_notes() {
        let out =
            b"\x1b]133;D;1\x07\x1b]133;A;cl=m\x07$ \x1b]133;B\x07ls\x1b]133;C\x07x\x1b]133;D\x1b\\";
        assert_eq!(notes(&[out]), [Note::Done(Some(1)), Note::Prompt, Note::Done(None)]);
        assert_eq!(notes(&[b"\x1b]133;A;k=s\x07> \x1b]133;P;k=i\x07"]), []);
        assert_eq!(notes(&[b"\x1b]133;D;-1073741510;x\x07"]), [Note::Done(Some(-1073741510))]);
    }

    #[test]
    fn a_title_is_aborted_at_its_own_cap() {
        for number in *b"02" {
            let mut s = OscScanner::default();
            // The number and the title fill it to the byte, also across reads.
            let mut title = vec![0x1b, b']', number, b';'];
            title.resize(2 + TITLE_MAX, b'x');
            s.feed(&title);
            assert!(s.cuts().is_empty());
            s.feed(b"\x07");
            assert!(s.cuts().is_empty(), "a title of the most bytes stays whole");
            // 100 KB of title: cut before the byte past the cap, the rest is plain output.
            title.resize(100_000, b'x');
            s.feed(&title);
            assert_eq!(s.cuts(), [Cut::Abort(2 + TITLE_MAX)]);
        }
    }

    #[test]
    fn a_control_between_esc_and_the_bracket_still_opens_an_osc() {
        // As vte frames it: a C0, DEL or high byte keeps the escape open, CAN ends it.
        for between in [b'\r', 0x7f, 0xff] {
            let mut s = OscScanner::default();
            assert_eq!(s.feed(&[0x1b, between, b']', b'7', b';', b'x', 0x07]), [osc(7, "x")]);
        }
        assert!(scan(&[b"\x1b\x18]7;x\x07"]).is_empty());
    }

    #[test]
    fn an_osc_of_the_most_bytes_is_still_taken() {
        let mut copy = b"\x1b]52;c;".to_vec();
        copy.resize(OSC_MAX + 2, b'A');
        copy.push(0x07);
        let mut s = OscScanner::default();
        assert_eq!(s.feed(&copy).len(), 1);
        assert!(s.cuts().is_empty());
        assert!(WANTED.iter().all(|&(_, max)| max <= OSC_MAX));
    }

    #[test]
    fn invalid_utf8_is_replaced_not_refused() {
        let mut bytes = line(r#"{"k":"shell","detail":"a?b"}"#);
        let at = bytes.iter().position(|&b| b == b'?').unwrap();
        bytes[at] = 0xff;
        let out = lines(&[&bytes]);
        let info = parse_pulse_osc(&out[0]).unwrap();
        assert_eq!(info.detail, Some(format!("a{}b", char::REPLACEMENT_CHARACTER)));
    }
}
