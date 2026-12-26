//! What the loop says, read from the bytes ssh brings. A server may say anything: numbers are checked,
//! sizes are bounded, and what does not read ends the connection.

use crate::{Failed, Output, System};
use trunkr_core::sftp::visible_name;

/// The first line of the loop.
const MARK: &str = "trunkr-runner ";
/// What a server may print before that: a login message, the output of a start-up file.
const MAX_BEFORE: usize = 64 * 1024;
/// More than the longest line in front of an answer.
const MAX_HEAD: usize = 128;
/// A system's name is a word.
const MAX_SYSTEM: usize = 40;

/// How the loop began.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Greeting {
    /// It is there: what the server runs on, its time in Unix seconds if it said one, and the bytes
    /// behind the line.
    Ready(System, Option<i64>, Vec<u8>),
    NoTemp,
    /// Too much came without it.
    Noise,
}

/// Looks for the loop's first line in all that came so far. `None`: not yet.
pub(crate) fn greeting(came: &[u8]) -> Option<Greeting> {
    let mut at = 0;
    while let Some(end) = came[at..].iter().position(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(&came[at..at + end]);
        at += end + 1;
        match line.trim_end_matches('\r').strip_prefix(MARK) {
            Some("no-tmp") => return Some(Greeting::NoTemp),
            Some(rest) => {
                if let Some((time, system)) =
                    rest.strip_prefix("1 ").and_then(|r| r.split_once(' '))
                {
                    let (system, time) = (system_named(system), time.parse().ok());
                    return Some(Greeting::Ready(system, time, came[at..].to_vec()));
                }
            }
            None => {}
        }
        if at > MAX_BEFORE {
            return Some(Greeting::Noise);
        }
    }
    (came.len() > MAX_BEFORE).then_some(Greeting::Noise)
}

fn system_named(name: &str) -> System {
    match name.trim() {
        "Linux" => System::Linux,
        "Darwin" => System::MacOs,
        other => System::Other(visible_name(&other.chars().take(MAX_SYSTEM).collect::<String>())),
    }
}

/// The loop said something that is no answer to what was asked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Broken;

struct Head {
    code: i32,
    out: usize,
    err: usize,
    cut: bool,
}

/// One answer, as it comes in.
pub(crate) struct Reading {
    number: u64,
    max_out: usize,
    head: Option<Head>,
    came: Vec<u8>,
}

impl Reading {
    /// The answer to request `number`, which may send `max_out` bytes of each output.
    pub(crate) fn new(number: u64, max_out: usize) -> Reading {
        Reading { number, max_out, head: None, came: Vec::new() }
    }

    /// The program ended, and its output is on its way.
    pub(crate) fn began(&self) -> bool {
        self.head.is_some()
    }

    /// Takes what came in. `Some`: that was all of it.
    pub(crate) fn take(&mut self, bytes: &[u8]) -> Result<Option<Result<Output, Failed>>, Broken> {
        self.came.extend_from_slice(bytes);
        if self.head.is_none() {
            let Some(end) = self.came.iter().position(|&b| b == b'\n') else {
                return if self.came.len() > MAX_HEAD { Err(Broken) } else { Ok(None) };
            };
            let line = std::str::from_utf8(&self.came[..end]).map_err(|_| Broken)?;
            match self.head(line).ok_or(Broken)? {
                Ok(head) => self.head = Some(head),
                // Nothing comes behind it.
                Err(_) if self.came.len() > end + 1 => return Err(Broken),
                Err(failed) => return Ok(Some(Err(failed))),
            }
            self.came.drain(..=end);
        }
        let Some(head) = &self.head else { return Ok(None) };
        let all = head.out + head.err;
        if self.came.len() < all {
            return Ok(None);
        }
        if self.came.len() > all {
            return Err(Broken);
        }
        let stderr = self.came.split_off(head.out);
        let stdout = std::mem::take(&mut self.came);
        Ok(Some(Ok(Output { code: head.code, stdout, stderr, cut: head.cut })))
    }

    fn head(&self, line: &str) -> Option<Result<Head, Failed>> {
        let mut fields = line.split(' ');
        let mut next = || fields.next();
        if next()? != self.number.to_string() {
            return None;
        }
        let code = match next()? {
            "program" => return Some(Err(Failed::NoProgram)),
            "folder" => return Some(Err(Failed::NoFolder)),
            "tmp" => return Some(Err(Failed::NoTemp)),
            code => code.parse().ok()?,
        };
        let mut size = || -> Option<usize> { next()?.parse().ok() };
        let (out, err, was) = (size()?, size()?, size()?);
        let fits = out <= self.max_out && err <= self.max_out && was >= out;
        (fits && fields.next().is_none()).then_some(Ok(Head { code, out, err, cut: was > out }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loop_is_found_behind_what_a_server_prints_first() {
        let ready = |time, rest: &[u8]| Some(Greeting::Ready(System::Linux, time, rest.to_vec()));
        assert_eq!(greeting(b"\ntrunkr-runner 1 1790000000 Linux\n"), ready(Some(1790000000), b""));
        let behind = greeting(b"Hi $USER\r\ntrunkr-runner 1 17 Linux\r\n1 0");
        assert_eq!(behind, ready(Some(17), b"1 0"));
        assert_eq!(greeting(b"echo trunkr-runner 1 1 Linux\ntrunkr-runner 1 1 Lin"), None);
        // A server whose `date` knows no seconds.
        assert_eq!(greeting(b"trunkr-runner 1  Linux\n"), ready(None, b""));
        assert_eq!(greeting(b"trunkr-runner 1 %s Linux\n"), ready(None, b""));
        assert_eq!(greeting(b"\ntrunkr-runner no-tmp\n"), Some(Greeting::NoTemp));
        assert_eq!(greeting(&[b'x'; MAX_BEFORE + 1]), Some(Greeting::Noise));
        assert_eq!(greeting("x\n".repeat(MAX_BEFORE).as_bytes()), Some(Greeting::Noise));
        let odd = greeting(b"trunkr-runner 1 1 MINGW64_NT\x1b[2J\n");
        let Some(Greeting::Ready(System::Other(name), ..)) = odd else { panic!("{odd:?}") };
        assert!(!name.contains('\x1b') && name.starts_with("MINGW64_NT"), "{name}");
    }

    #[test]
    fn an_answer_is_read_in_whatever_pieces_it_comes() {
        let whole = b"7 3 5 4 9\nhelloerr!";
        let out = Output { code: 3, stdout: b"hello".into(), stderr: b"err!".into(), cut: true };
        for cut in 0..whole.len() {
            let mut reading = Reading::new(7, 5);
            assert_eq!(reading.take(&whole[..cut]), Ok(None), "{cut}");
            assert_eq!(reading.take(&whole[cut..]), Ok(Some(Ok(out.clone()))), "{cut}");
        }
        assert_eq!(Reading::new(1, 0).take(b"1 0 0 0 0\n"), Ok(Some(Ok(Output::default()))));
        let gone = Reading::new(2, 9).take(b"2 folder 0 0 0\n");
        assert_eq!(gone, Ok(Some(Err(Failed::NoFolder))));
    }

    #[test]
    fn what_is_no_answer_is_refused() {
        for said in [
            &b"8 0 0 0 0\n"[..],
            b"7 0 6 0 6\n",
            b"7 0 0 6 0\n",
            b"7 0 5 0 4\n",
            b"7 0 -1 0 0\n",
            b"7 0 0 0\n",
            b"7 0 0 0 0 0\n",
            b"7 x 0 0 0\n",
            b"7 0 1 0 1\nab",
            b"7 folder 0 0 0\nx",
            b"\xff\n",
            &[b'7'; MAX_HEAD + 1],
        ] {
            assert_eq!(Reading::new(7, 5).take(said), Err(Broken), "{said:?}");
        }
    }
}
