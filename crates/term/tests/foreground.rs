//! The folder of a pane's foreground process, from the OS (#1036): a shell that sends no OSC 7
//! still tells where it is, and a program it runs where that program is.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use manifold_core::palette::ThemeId;
use manifold_term::foreground::foreground_cwd;
use manifold_term::{SpawnSpec, Terminal, WindowSize};

/// Waits until the pane's foreground folder is `want`.
fn wait_for_folder(terminal: &Terminal, want: &Path) {
    let pid = terminal.pid().expect("its shell");
    let want = want.canonicalize().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let got = foreground_cwd(pid);
        if got.as_ref().and_then(|g| g.canonicalize().ok()).as_ref() == Some(&want) {
            return;
        }
        assert!(Instant::now() < deadline, "foreground folder {got:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_cd_and_a_running_program_show_in_the_foreground_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    std::fs::create_dir(dir.path().join("other")).unwrap();
    // An interactive sh without the user's rc files: no OSC 7, job control on.
    let spec = SpawnSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-i".into()],
        cwd: dir.path().to_path_buf(),
        env: vec![("ENV".into(), None), ("PS1".into(), Some("$ ".into()))],
    };
    let (wake, _woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 100, num_lines: 30, cell_width: 8, cell_height: 17 };
    let terminal =
        Terminal::spawn(size, &spec, *ThemeId::Graphite.terminal(), wake, None).expect("spawn");
    wait_for_folder(&terminal, dir.path());

    terminal.input(b"cd repo\r");
    wait_for_folder(&terminal, &dir.path().join("repo"));

    // A program in the foreground: its folder, not the shell's.
    terminal.input(b"(cd ../other && exec sleep 30)\r");
    wait_for_folder(&terminal, &dir.path().join("other"));
    // Ended: the shell's again.
    terminal.input(b"\x03");
    wait_for_folder(&terminal, &dir.path().join("repo"));

    terminal.input(b"cd ..\r");
    wait_for_folder(&terminal, dir.path());
    terminal.input(b"exit\r");
}
