//! Startup timing for the measurements in Manifold#1370: with `--timing <file>`, appends
//! `<label> <ms since main started>` lines to that file. Without the flag every call is a no-op.
//! Apart from that, every boot writes its phases to the data folder's `boot.log`.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use manifold_config::log::{BootPhase, BootTimings, append_rotating_log};

static START: OnceLock<Instant> = OnceLock::new();
static FILE: OnceLock<PathBuf> = OnceLock::new();
static FIRST_TEXT: AtomicBool = AtomicBool::new(false);

pub fn start(file: Option<PathBuf>) {
    START.get_or_init(Instant::now);
    if let Some(file) = file {
        let _ = FILE.set(file);
    }
}

pub fn mark(label: &str) {
    let (Some(start), Some(file)) = (START.get(), FILE.get()) else {
        return;
    };
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(out, "{label} {ms:.1}");
    }
}

/// The first frame that shows any shell text (the prompt, usually). Marked once.
pub fn first_text() {
    if !FIRST_TEXT.swap(true, Ordering::Relaxed) {
        mark("first-text");
    }
}

/// The data folder's `boot.log` (Electron's #996): one line per boot, when each phase came in ms
/// since `main` started. Local only, like `crash.log`.
static BOOT: Mutex<Option<(BootTimings, PathBuf)>> = Mutex::new(None);

pub fn boot_log(file: PathBuf) {
    let timings = BootTimings::new(env!("CARGO_PKG_VERSION"));
    *BOOT.lock().unwrap_or_else(PoisonError::into_inner) = Some((timings, file));
}

/// Marks `phase`; the first frame writes the line.
pub fn boot(phase: BootPhase) {
    let ms = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
    write_boot(|t| t.mark(phase, ms));
}

/// The line without a first frame, [`manifold_config::log::BOOT_PAINT_DEADLINE_MS`] after the
/// window: `reason` stands beside the missing `paint`.
pub fn boot_flush(reason: &str) {
    write_boot(|t| t.flush(reason));
}

fn write_boot(f: impl FnOnce(&mut BootTimings) -> Option<String>) {
    let mut boot = BOOT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((timings, file)) = boot.as_mut()
        && let Some(line) = f(timings)
    {
        append_rotating_log(file, &line);
    }
}
