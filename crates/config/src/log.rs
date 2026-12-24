//! The local logs in the data folder (Electron's `src/main/rotating-log.ts`, `crash-log.ts` and
//! `src/shared/boot-timings.ts` at 1d9af70f): `crash.log` takes every panic verbatim, `boot.log`
//! one timing line per boot. Neither ever leaves the machine, and nothing here may fail or panic:
//! one caller is the panic hook.
//!
//! Not ported: Node's `silenceStreamErrors` and the console latch. They exist because a dead
//! stdout turns `console.error` into another exception; here the default panic hook ignores a
//! failed stderr write, and so does everything below.

use std::backtrace::Backtrace;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Rotate when the file passes this many bytes. One previous generation (`<file>.1`) is kept.
pub const LOG_ROTATE_BYTES: u64 = 1_000_000;

/// Appends `<ISO timestamp> <body>` and a newline to `file`, rotating first once the file is past
/// [`LOG_ROTATE_BYTES`]. `body` is written verbatim: a crash entry is a backtrace, whose newlines
/// are the point. A failed rotation (a reader holding the file open on Windows) still appends: an
/// oversized log beats a lost one.
pub fn append_rotating_log(file: &Path, body: &str) {
    if fs::metadata(file).is_ok_and(|m| m.len() > LOG_ROTATE_BYTES) {
        let mut previous = file.as_os_str().to_owned();
        previous.push(".1");
        // Replaces an older `.1` on every platform, so it needs no delete first.
        let _ = fs::rename(file, previous);
    }
    if let Ok(mut out) = OpenOptions::new().create(true).append(true).open(file) {
        // One write, so two threads logging at once do not interleave inside a line.
        let _ = out.write_all(format!("{} {body}\n", iso_time(SystemTime::now())).as_bytes());
    }
}

/// `toISOString()`: `2023-11-14T22:13:20.000Z`, in UTC. A clock before 1970 reads as 1970.
fn iso_time(t: SystemTime) -> String {
    let ms = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis()) as i64;
    let (days, ms) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's `civil_from_days`: the proleptic Gregorian date of a day count.
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s, milli) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{milli:03}Z")
}

/// How many identical consecutive crashes are written before the log goes quiet about them. Low on
/// purpose: the log rotates at 1 MB keeping one generation, and in the field a crash loop
/// overwrote the exception that started it within seconds.
pub const CRASH_REPEAT_MAX: u32 = 3;

/// The crash funnel's memory, which collapses a repeating crash so the log keeps what came first.
#[derive(Debug, Default)]
pub struct CrashLog {
    last_key: String,
    repeats: u32,
}

impl CrashLog {
    /// The entry to write for a crash, or `None` while an identical one repeats. `label` and
    /// `message` decide what is identical; `detail` (the backtrace) is what gets written. The
    /// silence is announced once, so a reader can tell "it stopped" from "it is still going"; a
    /// different crash resets the count.
    pub fn entry(&mut self, label: &str, message: &str, detail: &str) -> Option<String> {
        let key = format!("{label}|{message}");
        self.repeats = if key == self.last_key { self.repeats.saturating_add(1) } else { 0 };
        self.last_key = key;
        if self.repeats < CRASH_REPEAT_MAX {
            Some(format!("[{label}] {detail}"))
        } else if self.repeats == CRASH_REPEAT_MAX {
            Some(format!("[{label}] {SUPPRESSED}: {message}"))
        } else {
            None
        }
    }
}

const SUPPRESSED: &str = "repeating identically — further copies suppressed";

/// Every panic from here on also goes into `file` (the data folder's `crash.log`), after the
/// default hook has printed it to stderr as before.
pub fn log_panics(file: PathBuf) {
    let crashes = Mutex::new(CrashLog::default());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("Box<dyn Any>");
        let detail = format!("{info}\n{}", Backtrace::force_capture());
        // Held while writing, so two threads panicking at once write one entry after the other.
        let mut log = crashes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = log.entry("panic", message, &detail) {
            append_rotating_log(&file, &entry);
        }
    }));
}

/// The phases of a boot, in the order they happen (Electron's, without its splash and update gate,
/// which this app does not have). The gap printed beside a phase is measured against the previous
/// one that happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootPhase {
    /// The platform is up: everything before is OS and loading, not ours.
    Ready,
    /// The window exists.
    Window,
    /// The synchronous setup after the window finished.
    Setup,
    /// The window's first frame. Marking it writes the line.
    Paint,
}

const BOOT_PHASES: [&str; 4] = ["ready", "window", "setup", "paint"];

/// How long after the window the line is written even without a first frame. Generous: a cold
/// start measured ~16 s in Electron, and a late line is still a line.
pub const BOOT_PAINT_DEADLINE_MS: u64 = 60_000;

/// The one `boot.log` line of a boot (#996 in Electron): when each phase happened, so a slow start
/// can be put down to a phase instead of guessed at. Measurement only.
#[derive(Debug)]
pub struct BootTimings {
    version: String,
    marks: [Option<i64>; 4],
    written: bool,
}

impl BootTimings {
    pub fn new(version: &str) -> BootTimings {
        BootTimings { version: version.to_owned(), marks: [None; 4], written: false }
    }

    /// Records that `phase` happened `ms` after the process started, in whole milliseconds. The
    /// first mark of a phase wins: a window created again later must not rewrite the boot.
    /// Returns the line to append to `boot.log` once `Paint` is marked.
    pub fn mark(&mut self, phase: BootPhase, ms: f64) -> Option<String> {
        let at = &mut self.marks[phase as usize];
        if self.written || at.is_some() {
            return None;
        }
        *at = Some(ms.round() as i64);
        if phase == BootPhase::Paint { self.flush("paint") } else { None }
    }

    /// The line now, for the backstop [`BOOT_PAINT_DEADLINE_MS`] after the window when no first
    /// frame came: `reason` is printed beside the missing `paint`. At most one line per boot,
    /// whichever of paint and backstop comes first.
    pub fn flush(&mut self, reason: &str) -> Option<String> {
        if self.written {
            return None;
        }
        self.written = true;
        Some(self.line(reason))
    }

    /// `[boot 0.52.0] ready=812ms window=2351ms(+1539) setup=2602ms(+251) paint=8200ms(+5598)`.
    /// Every value is our own clock, enums and version, so the line is written verbatim.
    fn line(&self, reason: &str) -> String {
        let mut line = format!("[boot {}]", self.version);
        let mut prev: Option<i64> = None;
        for (i, (name, at)) in BOOT_PHASES.iter().zip(self.marks).enumerate() {
            line.push_str(&format!(" {name}="));
            let Some(at) = at else {
                line.push_str("none");
                if i == BootPhase::Paint as usize && !reason.is_empty() {
                    line.push_str(&format!("({reason})"));
                }
                continue;
            };
            line.push_str(&format!("{at}ms"));
            if let Some(prev) = prev {
                let gap = at.saturating_sub(prev);
                line.push_str(&if gap >= 0 { format!("(+{gap})") } else { format!("({gap})") });
            }
            prev = Some(at);
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::BootPhase::*;

    const ISO_LEN: usize = "2023-11-14T22:13:20.000Z ".len();

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn iso_time_is_utc_with_milliseconds() {
        let at = |ms: u64| iso_time(UNIX_EPOCH + std::time::Duration::from_millis(ms));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(at(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(951_868_799_999), "2000-02-29T23:59:59.999Z");
        assert_eq!(at(4_107_542_400_000), "2100-03-01T00:00:00.000Z");
    }

    #[test]
    fn appends_one_timestamped_line_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.log");
        append_rotating_log(&file, "[boot] hello");
        append_rotating_log(&file, "Error: boom\n    at frame\r    at frame2");
        let text = read(&file);
        let first = text.lines().next().unwrap();
        assert!(first.ends_with("Z [boot] hello"));
        assert_eq!(&first[ISO_LEN..], "[boot] hello");
        // Not sanitized: a backtrace keeps its line breaks.
        assert!(text.ends_with("Z Error: boom\n    at frame\r    at frame2\n"));
    }

    #[test]
    fn rotates_past_the_limit_keeping_one_generation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.log");
        let old = dir.path().join("test.log.1");
        fs::write(&file, "y".repeat(LOG_ROTATE_BYTES as usize)).unwrap();
        append_rotating_log(&file, "at the limit");
        assert!(!old.exists(), "exactly at the limit stays: the check is `>`");

        fs::write(&file, "a".repeat(LOG_ROTATE_BYTES as usize + 1)).unwrap();
        append_rotating_log(&file, "gen one");
        assert_eq!(read(&old).len(), LOG_ROTATE_BYTES as usize + 1);
        assert_eq!(&read(&file)[ISO_LEN..], "gen one\n");

        fs::write(&file, "b".repeat(LOG_ROTATE_BYTES as usize + 1)).unwrap();
        append_rotating_log(&file, "gen two");
        assert!(read(&old).starts_with('b'));
        assert!(!dir.path().join("test.log.2").exists());
    }

    #[test]
    fn never_fails_and_a_failed_rotation_still_logs() {
        let dir = tempfile::tempdir().unwrap();
        let unwritable = dir.path().join("no-such-dir").join("test.log");
        append_rotating_log(&unwritable, "dropped");
        assert!(!unwritable.exists());

        // The rename target is a non-empty folder, so the rotation fails; the file stays writable.
        let file = dir.path().join("test.log");
        fs::write(&file, "z".repeat(LOG_ROTATE_BYTES as usize + 1)).unwrap();
        fs::create_dir_all(dir.path().join("test.log.1").join("child")).unwrap();
        append_rotating_log(&file, "logged anyway");
        let text = read(&file);
        assert!(text.starts_with("zzz"));
        assert!(text.ends_with(" logged anyway\n"));
    }

    #[test]
    fn crash_entries_carry_label_and_detail() {
        let mut log = CrashLog::default();
        assert_eq!(
            log.entry("panic", "boom", "panicked at a.rs:1:1:\nboom").as_deref(),
            Some("[panic] panicked at a.rs:1:1:\nboom")
        );
        // The same message under another label is another crash.
        assert!(log.entry("render", "boom", "boom").is_some());
    }

    #[test]
    fn identical_crashes_collapse_so_the_first_survives() {
        let mut log = CrashLog::default();
        let mut written = vec![log.entry("panic", "the ORIGINAL", "the ORIGINAL").unwrap()];
        written.extend((0..500).filter_map(|_| log.entry("panic", "write EPIPE", "write EPIPE")));
        assert!(written[0].contains("the ORIGINAL"));
        assert_eq!(written.len(), 1 + CRASH_REPEAT_MAX as usize + 1);
        let last = written.last().unwrap();
        assert!(last.contains("further copies suppressed") && last.contains("write EPIPE"));

        // A different crash resets the count.
        assert_eq!(
            log.entry("panic", "something else", "something else").as_deref(),
            Some("[panic] something else")
        );
        assert!(log.entry("panic", "write EPIPE", "write EPIPE").is_some());
    }

    fn boot(marks: &[(BootPhase, f64)]) -> BootTimings {
        let mut b = BootTimings::new("0.52.0");
        for &(phase, ms) in marks {
            assert_eq!(b.mark(phase, ms), None);
        }
        b
    }

    #[test]
    fn the_line_has_every_phase_with_its_gap() {
        let mut b = boot(&[(Ready, 812.4)]);
        assert_eq!(b.mark(Window, 2351.0), None);
        assert_eq!(b.mark(Setup, 2602.0), None);
        let want = "[boot 0.52.0] ready=812ms window=2351ms(+1539) setup=2602ms(+251) \
                    paint=8200ms(+5598)";
        assert_eq!(b.mark(Paint, 8200.0).as_deref(), Some(want));
        assert_eq!(b.flush("backstop"), None, "one line per boot");
    }

    #[test]
    fn missing_phases_print_none_and_gaps_skip_them() {
        let mut b = boot(&[(Ready, 500.0), (Setup, 700.0)]);
        let want = "[boot 0.52.0] ready=500ms window=none setup=700ms(+200) paint=900ms(+200)";
        assert_eq!(b.mark(Paint, 900.0).as_deref(), Some(want));
        // The first phase that happened has nothing to measure against; a gap can be negative.
        let mut b = boot(&[(Window, 5.0), (Setup, 3.0)]);
        let want = "[boot 0.52.0] ready=none window=5ms setup=3ms(-2) paint=none";
        assert_eq!(b.flush("").as_deref(), Some(want));
    }

    #[test]
    fn the_backstop_names_the_missing_paint_and_wins_once() {
        let mut b = boot(&[(Ready, 100.0), (Window, 200.0)]);
        let want = "[boot 0.52.0] ready=100ms window=200ms(+100) setup=none \
                    paint=none(no first frame within 60000ms)";
        assert_eq!(b.flush("no first frame within 60000ms").as_deref(), Some(want));
        assert_eq!(b.mark(Paint, 70_000.0), None);
        assert_eq!(b.flush("again"), None);
        // A painted line carries no reason.
        let mut b = boot(&[(Ready, 1.0)]);
        assert!(b.mark(Paint, 2.0).unwrap().ends_with(" paint=2ms(+1)"));
        assert_eq!(b.flush("backstop"), None);
    }

    #[test]
    fn the_first_mark_wins() {
        let mut b = boot(&[(Window, 100.0), (Window, 9000.0)]);
        let line = b.mark(Paint, 9100.0).unwrap();
        assert!(line.contains("window=100ms") && line.contains("paint=9100ms(+9000)"));
    }
}
