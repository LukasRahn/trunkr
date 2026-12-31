//! One command of the user's that runs to its end while they look at something else: ended with all it
//! started, and what it writes kept as it comes, both outputs in the order they were written.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{ErrorKind, PipeReader, Read, pipe};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::checks::written_line;
use crate::run::{Call, ENGLISH, Failed, Opts, Watch, run_program};

/// So much of what it wrote is kept: the end, where it says what went wrong.
const LINES: usize = 2000;
/// A line without an end keeps so much of its start.
const LINE: usize = 8 * 1024;

/// It may install and build everything.
const TASK: Opts = Opts { timeout: Duration::from_secs(60 * 60), env: &[], max_out: 0 };

/// How long the end of what it wrote is waited for. What it left running may hold the pipe for good.
const REST: Duration = Duration::from_millis(500);

/// What a [`run_task`] wrote so far, line by line.
#[derive(Clone, Default)]
pub struct Written(Arc<Mutex<Kept>>);

#[derive(Default)]
struct Kept {
    lines: VecDeque<String>,
    /// Earlier lines are gone.
    cut: bool,
    /// The line that has no end yet.
    open: Vec<u8>,
    closed: bool,
}

impl Written {
    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Its lines, and whether there were more before them.
    pub fn text(&self) -> (String, bool) {
        let kept = self.lock();
        let open = written_line(&text_of(&kept.open));
        let open = Some(open).filter(|open| !open.is_empty());
        let mut lines: Vec<&str> =
            kept.lines.iter().map(String::as_str).chain(open.as_deref()).collect();
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        (lines.join("\n"), kept.cut)
    }

    /// The last line that says something.
    pub fn last(&self) -> String {
        let kept = self.lock();
        let open = written_line(&text_of(&kept.open));
        if !open.is_empty() {
            return open;
        }
        kept.lines.iter().rev().find(|line| !line.is_empty()).cloned().unwrap_or_default()
    }

    fn take(&self, read: &[u8]) {
        let mut kept = self.lock();
        for part in read.split_inclusive(|&b| b == b'\n') {
            let ends = part.ends_with(b"\n");
            let part = if ends { &part[..part.len() - 1] } else { part };
            // A line of progress writes over itself: what it said before is gone from a terminal too.
            if kept.open.ends_with(b"\r") && !part.is_empty() {
                kept.open.clear();
            }
            let after = part.iter().rposition(|&b| b == b'\r').filter(|&at| at + 1 < part.len());
            if let Some(at) = after {
                kept.open.clear();
                kept.open.extend_from_slice(&part[at + 1..]);
            } else {
                kept.open.extend_from_slice(part);
            }
            kept.open.truncate(LINE);
            if ends {
                let line = std::mem::take(&mut kept.open);
                kept.lines.push_back(written_line(&text_of(&line)));
                if kept.lines.len() > LINES {
                    kept.lines.pop_front();
                    kept.cut = true;
                }
            }
        }
    }

    fn drain(&self, mut pipe: PipeReader) {
        let mut buf = vec![0; 16 * 1024];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.take(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        self.lock().closed = true;
    }
}

/// What `line` says. Most programs write UTF-8, but Windows' own shells and tools write the letters of
/// the console where nobody shows them.
fn text_of(line: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(line) {
        Ok(text) => text.into(),
        // The rest of its last letter is still to come.
        Err(cut) if cut.error_len().is_none() => String::from_utf8_lossy(line),
        Err(_) => of_console(line).map_or_else(|| String::from_utf8_lossy(line), Cow::from),
    }
}

#[cfg(windows)]
fn of_console(line: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
    let len = i32::try_from(line.len()).ok()?;
    let mut wide = vec![0_u16; line.len()];
    // SAFETY: both buffers are as long as is said, and no letter there takes more than one of `wide`
    // for each of its bytes.
    let got = unsafe {
        MultiByteToWideChar(CP_OEMCP, 0, line.as_ptr(), len, wide.as_mut_ptr(), wide.len() as i32)
    };
    let got = usize::try_from(got).ok().filter(|&got| got > 0)?;
    Some(String::from_utf16_lossy(&wide[..got]))
}

#[cfg(not(windows))]
fn of_console(_: &[u8]) -> Option<String> {
    None
}

/// Runs `program` in `cwd` until it ends or `watch` is cancelled, which ends all it started. Its exit
/// code. `prepare` gives it its arguments and its environment.
pub fn run_task(
    program: &Path,
    cwd: &str,
    watch: &Watch,
    written: &Written,
    prepare: impl FnOnce(&mut Command),
) -> Result<i32, Failed> {
    let (reader, writer) = pipe().map_err(|_| Failed::Broken)?;
    let errors = writer.try_clone().map_err(|_| Failed::Broken)?;
    let to = written.clone();
    thread::spawn(move || to.drain(reader));
    let call = Call { watch: Some(watch), ..Call::new(&[], cwd, &TASK) };
    let ended = run_program(program, &call, |cmd| {
        // It is the user's, in the language of their system.
        for (var, _) in ENGLISH {
            match std::env::var_os(var) {
                Some(own) => cmd.env(var, own),
                None => cmd.env_remove(var),
            };
        }
        prepare(cmd);
        cmd.stdout(writer).stderr(errors);
    });
    let until = Instant::now() + REST;
    while !written.lock().closed && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    ended.map(|out| out.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_program_writes_is_kept_as_a_terminal_shows_it() {
        let written = Written::default();
        written.take(b"one\r\n\x1b[32mtwo\x1b[0m\n10%\r55");
        assert_eq!((written.last(), written.text().0), ("55".into(), "one\ntwo\n55".into()));
        written.take(b"%\r100%\n\n");
        assert_eq!(written.last(), "100%");
        assert_eq!(written.text(), ("one\ntwo\n100%".to_owned(), false));
        for at in 0..LINES {
            written.take(format!("line {at}\n").as_bytes());
        }
        let (text, cut) = written.text();
        assert!(cut && text.starts_with("line 0\n"), "{}", &text[..20]);
    }

    #[test]
    fn a_line_reads_whatever_letters_it_came_in() {
        assert_eq!(text_of("f\u{fc}r".as_bytes()), "f\u{fc}r");
        // Cut within its last letter, which comes with the next read.
        assert_eq!(text_of(b"f\xc3"), "f\u{fffd}");
        // A shell of Windows', in whichever letters this one has.
        let said = text_of(b"f\x81r");
        assert!(said.starts_with('f') && said.ends_with('r') && said.chars().count() == 3);
        assert_eq!(said.contains('\u{fffd}'), !cfg!(windows), "{said}");
    }

    #[test]
    fn a_task_ends_with_its_code_and_both_its_outputs() {
        let (written, watch) = (Written::default(), Watch::default());
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let run = |script: &str| {
            let shell = if cfg!(windows) { "cmd" } else { "/bin/sh" };
            let flag = if cfg!(windows) { "/c" } else { "-c" };
            run_task(Path::new(shell), &cwd, &watch, &written, |cmd| {
                cmd.args([flag, script]);
            })
        };
        assert_eq!(run("echo out&& echo err 1>&2&& echo end&& exit 3"), Ok(3));
        let lines: Vec<String> = written.text().0.lines().map(|l| l.trim().to_owned()).collect();
        assert_eq!(lines, ["out", "err", "end"]);
        watch.cancel();
        assert_eq!(run("echo late"), Err(Failed::Cancelled));
        assert!(!written.text().0.contains("late"));
    }
}
