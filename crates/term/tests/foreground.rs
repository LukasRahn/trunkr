//! The folder of a pane's foreground process, from the OS (#1036): a shell that sends no OSC 7
//! still tells where it is, and a program it runs where that program is. Also which agent it is.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use trunkr_core::palette::ThemeId;
use trunkr_core::{agents, command_name};
use trunkr_term::foreground::{foreground_cwd, front_args};
use trunkr_term::{SpawnSpec, Terminal, WindowSize};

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

/// An interactive sh in `dir`, without the user's rc files: no OSC 7, job control on.
fn shell_in(dir: &Path) -> Terminal {
    let spec = SpawnSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-i".into()],
        cwd: dir.to_path_buf(),
        env: vec![("ENV".into(), None), ("PS1".into(), Some("$ ".into()))],
    };
    let (wake, _woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 100, num_lines: 30, cell_width: 8, cell_height: 17 };
    Terminal::spawn(size, &spec, *ThemeId::Graphite.terminal(), wake, None).expect("spawn")
}

/// WHEN node runs OpenCode by the link npm made for it THEN what is in front is OpenCode.
#[test]
fn an_agent_behind_npms_link_is_in_front() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, package) = (dir.path().join("bin"), dir.path().join("lib/node_modules/opencode-ai"));
    std::fs::create_dir_all(package.join("bin")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(package.join("bin/opencode"), "read wait\n").unwrap();
    let link = |to: &Path, name: &str| std::os::unix::fs::symlink(to, bin.join(name)).unwrap();
    link(Path::new("../lib/node_modules/opencode-ai/bin/opencode"), "opencode");
    // Any program that runs a script by its path does for node.
    link(Path::new("/bin/bash"), "node");
    let terminal = shell_in(dir.path());
    let pid = terminal.pid().expect("its shell");
    terminal.input(format!("{0}/node {0}/opencode\r", bin.display()).as_bytes());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let args = front_args(pid).unwrap_or_default();
        let name = command_name::command_name(&args);
        if name.and_then(|name| agents::of_line(&name)).is_some_and(|def| def.id == "opencode") {
            break;
        }
        assert!(Instant::now() < deadline, "in front: {args:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    terminal.input(b"\r");
    terminal.input(b"exit\r");
}

#[test]
fn a_cd_and_a_running_program_show_in_the_foreground_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    std::fs::create_dir(dir.path().join("other")).unwrap();
    let terminal = shell_in(dir.path());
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
