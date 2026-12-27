//! Whose keys the Kitty keyboard protocol changes (#1153), with real programs in a real terminal:
//! those of the program that turned it on, while it runs, and of nobody after it, however it ended.
//! Windows has none of it (`pty::KITTY_KEYBOARD`).
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::cell::Cell;
use std::process::Command;
use std::time::{Duration, Instant};

use trunkr_core::palette::ThemeId;
use trunkr_term::{SpawnSpec, Terminal, WindowSize};

/// Whether `terminal` comes to `what` in time.
fn comes(what: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

struct Pane {
    terminal: Terminal,
    dir: tempfile::TempDir,
    prompts: Cell<u32>,
}

impl Pane {
    /// An interactive sh without the user's rc files, job control on, in a folder with what a
    /// program prints: `on` and `set` turn the protocol on, `off` turns it on and off again.
    fn new() -> Pane {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("on", "\x1b[>1uasked\n"),
            ("alt", "\x1b[?1049h\x1b[>1uasked\n"),
            ("set", "\x1b[=5uasked\n"),
            ("off", "\x1b[>1u\x1b[<uasked\n"),
            ("none", "asked\n"),
        ] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-i".into()],
            cwd: dir.path().to_path_buf(),
            env: [("ENV", None), ("PS1", Some("$ ")), ("TERM", Some("xterm"))]
                .map(|(name, value)| (name.into(), value.map(str::to_owned)))
                .into(),
        };
        let (wake, _woken) = async_channel::bounded(1);
        let size = WindowSize { num_cols: 100, num_lines: 30, cell_width: 8, cell_height: 17 };
        let theme = *ThemeId::Graphite.terminal();
        let terminal = Terminal::spawn(size, &spec, theme, wake, None).expect("spawn");
        let pane = Pane { terminal, dir, prompts: Cell::new(0) };
        pane.prompt();
        pane
    }

    fn rows(&self) -> Vec<String> {
        let rows = self.terminal.screen_rows();
        rows.iter().map(|r| r.trim_end().to_owned()).filter(|r| !r.is_empty()).collect()
    }

    /// Waits for the shell's prompt, on a screen with nothing before this.
    fn prompt(&self) {
        let at_prompt = |rows: &[String]| rows.last().is_some_and(|row| row == "$");
        assert!(comes(|| at_prompt(&self.rows())), "no prompt: {:?}", self.rows());
        let count = self.prompts.replace(self.prompts.get() + 1).to_string();
        self.terminal.input(format!("clear; echo {count}\r").as_bytes());
        assert!(comes(|| self.rows() == [&count, "$"]), "no clear prompt: {:?}", self.rows());
    }

    /// Runs `cat <file> -` under the name `name`: it prints the file, then waits for input. Its
    /// process id.
    fn run(&self, name: &str, file: &str) -> String {
        let line = format!("bash -c 'echo $$ > pid; exec -a {name} cat {file} -'\r");
        self.terminal.input(line.as_bytes());
        assert!(comes(|| self.rows().iter().any(|r| r == "asked")), "{:?}", self.rows());
        std::fs::read_to_string(self.dir.path().join("pid")).unwrap().trim().to_owned()
    }

    fn flags(&self) -> u8 {
        self.terminal.keyboard_flags()
    }
}

fn kill(pid: &str) {
    let line = format!("kill -9 {pid}");
    assert!(Command::new("sh").args(["-c", &line]).status().unwrap().success());
}

#[test]
fn the_keys_follow_a_program_and_none_after_it_however_it_ended() {
    let pane = Pane::new();
    assert_eq!(pane.flags(), 0, "no program turned it on");
    for (file, flags) in [("on", 1), ("alt", 1), ("set", 5)] {
        // By Ctrl+D, by Ctrl+C, by force.
        for end in ["\x04", "\x03", ""] {
            let pid = pane.run("cat", file);
            assert!(comes(|| pane.flags() == flags), "{file}: {}", pane.flags());
            match end {
                "" => kill(&pid),
                keys => pane.terminal.input(keys.as_bytes()),
            }
            assert!(comes(|| pane.flags() == 0), "{file} ended by {end:?}");
            if file == "alt" {
                // Nobody left the alternate screen either.
                pane.terminal.input(b"printf '\\033[?1049l'\r");
                assert!(comes(|| !pane.terminal.alt_screen()));
            }
            pane.prompt();
            assert_eq!(pane.flags(), 0, "the shell after {file} ended by {end:?}");
            // The next one gets what it asks for, and nothing the last one left.
            pane.run("cat", "none");
            assert_eq!(pane.flags(), 0, "a program that never asked, after {file}");
            pane.terminal.input(b"\x04");
            pane.prompt();
            pane.run("cat", "off");
            assert_eq!(pane.flags(), 0, "one that turned it off again, after {file}");
            pane.terminal.input(b"\x04");
            pane.prompt();
        }
    }
}

/// A shell in the shell, whose program was ended by force.
#[test]
fn a_shell_started_by_hand_gets_plain_keys_too() {
    let pane = Pane::new();
    pane.terminal.input(b"PS1='in ' sh -i\r");
    let inner = || pane.rows().last().is_some_and(|row| row == "in");
    assert!(comes(inner), "{:?}", pane.rows());
    let pid = pane.run("cat", "on");
    assert!(comes(|| pane.flags() == 1));
    kill(&pid);
    assert!(comes(inner), "{:?}", pane.rows());
    assert_eq!(pane.flags(), 0);
}

/// What a shell prints itself changes nothing, nor what comes from a program that runs others where
/// nobody here sees them end.
#[test]
fn a_shell_and_a_connection_get_plain_keys() {
    let pane = Pane::new();
    pane.terminal.input(b"cat on; echo done\r");
    assert!(comes(|| pane.rows().iter().any(|r| r == "done")), "{:?}", pane.rows());
    pane.prompt();
    assert_eq!(pane.flags(), 0, "left by a program that ended at once");
    pane.terminal.input(b"printf '\\033[>1uasked\\n'\r");
    assert!(comes(|| pane.rows().iter().any(|r| r == "asked")), "{:?}", pane.rows());
    pane.prompt();
    assert_eq!(pane.flags(), 0, "the shell's own");
    for (name, flags) in [("ssh", 0), ("docker", 0), ("nvim", 1)] {
        pane.run(name, "on");
        let seen = comes(|| pane.flags() == flags);
        assert!(seen && pane.flags() == flags, "{name}: {}", pane.flags());
        pane.terminal.input(b"\x04");
        pane.prompt();
    }
}
