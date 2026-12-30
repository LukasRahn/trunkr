//! A test of a pty on the bundled pseudoconsole: a program takes the one beside itself, and a test
//! program lies alone in its folder. The files are those `node scripts/conpty.mjs` fetches.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Set in the copy that has the files beside it.
const COPY: &str = "TRUNKR_CONPTY_COPY";

/// The folder with the pinned pseudoconsole.
fn bundled_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TRUNKR_CONPTY_DIR") {
        return dir.into();
    }
    let exe = std::env::current_exe().unwrap();
    exe.parent().and_then(Path::parent).expect("the build folder").to_path_buf()
}

/// Runs `body`, the test `name`, in a copy of this binary with the pinned files beside it.
pub fn beside(name: &str, body: fn()) {
    if std::env::var_os(COPY).is_some() {
        return body();
    }
    let from = bundled_dir();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("copy.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    for (file, _) in trunkr_term::conpty::FILES {
        if let Err(e) = std::fs::copy(from.join(file), dir.path().join(file)) {
            panic!("{file}: {e}: node scripts/conpty.mjs {}", from.display());
        }
    }
    let args = [name, "--exact", "--nocapture", "--test-threads=1"];
    let status = std::process::Command::new(&exe).args(args).env(COPY, "1").status().unwrap();
    // The console host may outlive the copy for a moment and hold its file.
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::remove_dir_all(dir.path()).is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(status.success(), "{name} failed in the copy: {status}");
}
