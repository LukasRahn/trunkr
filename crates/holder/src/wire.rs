//! The wire between an app and a holder: frames of `[kind u8][len u32 LE][payload]`, at most
//! [`MAX_FRAME`] bytes of payload. The app speaks first ([`AppHello`], with the spec's token); the
//! holder answers with its own hello, its [`State`], the first paint in [`PAINT`] pieces, [`LIVE`],
//! then the program's output as it comes. Append-only: a kind a side does not know it skips, and
//! the app reads the holder's version from its hello.
//!
//! A chat's holder ([`crate::Spec::chat`]) has no terminal: behind its hello come [`BEGAN`], what
//! was said so far ([`SAID`]), [`LIVE`], then each line as it comes ([`SAYS`]). An entry and what an
//! app does ([`DO`]) may be longer than a frame: they go in [`pieces`].

use std::io::{self, Read};

use serde::{Deserialize, Serialize};
use trunkr_term::WindowSize;

/// The version this holder speaks.
pub const VERSION: u32 = 1;
/// A frame's payload at most.
pub const MAX_FRAME: usize = 1 << 20;
/// An app's hello at most: a connection that sends more first is no app.
pub const MAX_HELLO: usize = 4096;

/// Both ways, first: [`AppHello`], then [`HolderHello`].
pub const HELLO: u8 = 1;
/// App → holder: what the user typed or pasted, for the program.
pub const INPUT: u8 = 2;
/// App → holder: a new size ([`resize_payload`]).
pub const RESIZE: u8 = 3;
/// App → holder: end the program and the holder.
pub const KILL: u8 = 4;
/// Holder → app: [`State`].
pub const STATE: u8 = 5;
/// Holder → app: a piece of the first paint (`trunkr_term::paint::first_paint`, then the
/// status a pane shows as the OSCs that said it: `Terminal::attach`, #857).
pub const PAINT: u8 = 6;
/// Holder → app: the first paint is whole; output follows.
pub const LIVE: u8 = 7;
/// Holder → app: the program's output, as it came.
pub const OUTPUT: u8 = 8;
/// Holder → app: the program ended, with this code (u32 LE).
pub const EXIT: u8 = 9;
/// App → holder: the exit code arrived (#809). Only then is the holder's work done once that app
/// goes: one cut off before it read the code finds it again at its next attach.
pub const SEEN: u8 = 10;
/// App → holder: how many lines of history to keep (u32 LE), after each attach and at a change.
pub const SCROLLBACK: u8 = 11;
/// App → holder: the user cleared the screen (`Terminal::clears`), with one byte: 0 its rows, where
/// the holder's hello said it can, 1 by the command `cls`, which is typed next.
pub const CLEAR: u8 = 12;
/// Chat, holder → app: [`Began`].
pub const BEGAN: u8 = 13;
/// Chat, holder → app: a piece of an entry from before ([`crate::journal::Entry`]).
pub const SAID: u8 = 14;
/// Chat, holder → app: a piece of a new entry.
pub const SAYS: u8 = 15;
/// Chat, app → holder: a piece of what the app did ([`Done`]). It counts once it is whole.
pub const DO: u8 = 16;
/// The bytes of all pieces of one thing at most: the longest line an agent may say, or a message
/// with ten pictures of 3.5 MB, each in the note and in the line as base64, and room for what is
/// around it.
pub const MAX_WHOLE: usize = 128 << 20;

#[derive(Serialize, Deserialize)]
pub struct AppHello {
    pub version: u32,
    pub token: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HolderHello {
    pub version: u32,
    /// The program's process id (0: unknown).
    pub pid: u32,
    /// It takes a [`CLEAR`] of the rows.
    #[serde(default)]
    pub clears: bool,
}

/// What a chat's holder says of it first.
#[derive(Debug, Serialize, Deserialize)]
pub struct Began {
    /// [`crate::Spec::chat`].
    pub chat: String,
    /// Whether all that was said follows; else there was too much of it, and nothing does.
    pub whole: bool,
}

/// What an app did: its own note of it, and the lines its agent gets.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Empty where there is nothing to know of it.
    pub note: String,
    pub lines: Vec<String>,
    /// The agent's lines, by number, that no app will want again.
    pub forget: Vec<u64>,
}

impl Done {
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let forget: Vec<String> = self.forget.iter().map(u64::to_string).collect();
        for text in [&self.note, &forget.join(" ")].into_iter().chain(&self.lines) {
            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        out
    }

    pub fn read(mut bytes: &[u8]) -> Option<Done> {
        let mut all = Vec::new();
        while !bytes.is_empty() {
            let (len, rest) = bytes.split_first_chunk::<4>()?;
            let (text, rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
            all.push(std::str::from_utf8(text).ok()?.to_owned());
            bytes = rest;
        }
        let mut all = all.into_iter();
        let (note, forget) = (all.next()?, all.next()?);
        let forget = forget.split_whitespace().map(|n| n.parse().ok()).collect::<Option<_>>()?;
        Some(Done { note, lines: all.collect(), forget })
    }
}

/// `bytes` as the frames of `kind` that carry them: each begins with whether it is the last.
pub fn pieces(kind: u8, bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let count = bytes.len().div_ceil(MAX_FRAME - 1).max(1);
    (0..count).map(move |i| {
        let from = i * (MAX_FRAME - 1);
        let to = bytes.len().min(from + MAX_FRAME - 1);
        let mut payload = Vec::with_capacity(1 + to - from);
        payload.push(u8::from(i + 1 == count));
        payload.extend_from_slice(&bytes[from..to]);
        frame(kind, &payload)
    })
}

/// Puts [`pieces`] together again.
#[derive(Default)]
pub struct Whole(Vec<u8>);

impl Whole {
    /// The next piece's payload: all of it, once that was the last. An error past [`MAX_WHOLE`].
    pub fn take(&mut self, payload: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let wrong = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
        let (last, bytes) = payload.split_first().ok_or_else(|| wrong("an empty piece"))?;
        if self.0.len() + bytes.len() > MAX_WHOLE {
            return Err(wrong("too long"));
        }
        self.0.extend_from_slice(bytes);
        Ok((*last == 1).then(|| std::mem::take(&mut self.0)))
    }
}

/// What the first paint does not carry. The paint is for a terminal of this size: the app sizes
/// its own so before it parses the paint, and sends its size after.
#[derive(Debug, Serialize, Deserialize)]
pub struct State {
    pub cols: u16,
    pub rows: u16,
    pub title: Option<String>,
    /// The folder the shell last reported (#1185), and when the state a pane shows began, in ms
    /// since the epoch. Absent from an older holder, and where there is none.
    pub cwd: Option<String>,
    pub since: Option<u64>,
    /// How many lines of history the holder keeps: the paint has up to as many. Absent from an
    /// older holder.
    pub scrollback: Option<usize>,
}

/// A frame of `kind` with `payload`, which must fit one ([`MAX_FRAME`]).
pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= MAX_FRAME, "a frame of {} bytes", payload.len());
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// The next frame, `(kind, payload)`; a payload longer than `max` is an error.
pub fn read_frame(read: &mut impl Read, max: usize) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    read.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame too long"));
    }
    let mut payload = vec![0; len];
    read.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

/// [`RESIZE`]'s payload: columns, lines, cell width and height, u16 LE each.
pub fn resize_payload(size: WindowSize) -> [u8; 8] {
    let mut out = [0; 8];
    let values = [size.num_cols, size.num_lines, size.cell_width, size.cell_height];
    for (at, value) in values.into_iter().enumerate() {
        out[at * 2..at * 2 + 2].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// A [`RESIZE`]'s size; `None` for a payload of another length or a grid without cells.
pub fn read_resize(payload: &[u8]) -> Option<WindowSize> {
    let values: [u8; 8] = payload.try_into().ok()?;
    let value = |at: usize| u16::from_le_bytes([values[at * 2], values[at * 2 + 1]]);
    let size = WindowSize {
        num_cols: value(0),
        num_lines: value(1),
        cell_width: value(2),
        cell_height: value(3),
    };
    (size.num_cols > 0 && size.num_lines > 0).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_read_back_as_written() {
        let mut bytes = frame(OUTPUT, b"hello");
        bytes.extend(frame(LIVE, b""));
        let mut read = &bytes[..];
        assert_eq!(read_frame(&mut read, MAX_FRAME).unwrap(), (OUTPUT, b"hello".to_vec()));
        assert_eq!(read_frame(&mut read, MAX_FRAME).unwrap(), (LIVE, Vec::new()));
        assert!(read_frame(&mut read, MAX_FRAME).is_err(), "the end");
    }

    #[test]
    fn a_frame_longer_than_allowed_is_refused_before_it_is_read() {
        let bytes = frame(HELLO, &[0; MAX_HELLO + 1]);
        let err = read_frame(&mut &bytes[..], MAX_HELLO).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let mut head = vec![HELLO];
        head.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_frame(&mut &head[..], MAX_FRAME).is_err(), "no 4 GiB buffer for a header");
    }

    #[test]
    fn what_is_longer_than_a_frame_goes_in_pieces() {
        for len in [0, 5, MAX_FRAME - 1, MAX_FRAME, 3 * MAX_FRAME] {
            let bytes: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let (mut whole, mut got) = (Whole::default(), None);
            for sent in pieces(SAYS, &bytes) {
                assert!(got.is_none(), "one came after the last");
                let (kind, payload) = read_frame(&mut &sent[..], MAX_FRAME).unwrap();
                assert_eq!(kind, SAYS);
                got = whole.take(&payload).unwrap();
            }
            assert!(got == Some(bytes), "{len}");
        }
        assert!(Whole::default().take(&[]).is_err());
    }

    #[test]
    fn what_an_app_did_reads_back() {
        let lines = vec!["a".into(), String::new()];
        let done = Done { note: "{\"ä\":1}".into(), lines, forget: vec![3, 41] };
        assert_eq!(Done::read(&done.bytes()), Some(done));
        assert_eq!(Done::read(&[9, 0, 0, 0, 1]), None, "cut off");
        assert_eq!(Done::read(&[]), None);
    }

    /// #1185: an app that attaches to a holder of an older version still reads its state.
    #[test]
    fn an_older_holders_state_reads_without_the_new_fields() {
        let state: State = serde_json::from_str(r#"{"cols":80,"rows":24,"title":null}"#).unwrap();
        assert_eq!((state.cols, state.cwd, state.since), (80, None, None));
        assert_eq!(state.scrollback, None);
    }

    #[test]
    fn a_size_goes_through_and_a_grid_without_cells_does_not() {
        let size = WindowSize { num_cols: 120, num_lines: 40, cell_width: 9, cell_height: 18 };
        let back = read_resize(&resize_payload(size)).unwrap();
        assert_eq!(
            (back.num_cols, back.num_lines, back.cell_width, back.cell_height),
            (120, 40, 9, 18)
        );
        assert!(read_resize(&resize_payload(WindowSize { num_cols: 0, ..size })).is_none());
        assert!(read_resize(&[1, 2, 3]).is_none());
    }
}
