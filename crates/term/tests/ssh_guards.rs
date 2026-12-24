//! An SSH pane's guards on a real pty: they read what the program prints and type into it, and
//! the user's typing reaches them first. A shell script stands in for ssh and the remote shell.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use manifold_core::palette::ThemeId;
use manifold_core::ssh_guard::{SshGuards, init_steps};
use manifold_term::{SpawnSpec, Terminal, WindowSize};

struct Pane {
    terminal: Terminal,
    woken: async_channel::Receiver<()>,
}

/// `script` under `sh`, with guards that type `echo hi` at the first resting prompt.
fn start(script: &str) -> Pane {
    let spec = SpawnSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
    };
    let (wake, woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
    let guards = SshGuards::new(None, init_steps(Some("echo hi"), None), 0);
    let terminal = Terminal::spawn(size, &spec, *ThemeId::Graphite.terminal(), wake, Some(guards));
    Pane { terminal: terminal.expect("spawn"), woken }
}

impl Pane {
    fn screen(&self) -> String {
        let frame = self.terminal.frame();
        let rows = frame.rows.into_iter();
        rows.map(|r| r.segments.into_iter().map(|s| s.text).collect::<String>() + "\n").collect()
    }

    /// The screen once it shows `text`, or after `max` without it.
    fn wait_for(&self, text: &str, max: Duration) -> String {
        let deadline = Instant::now() + max;
        loop {
            let screen = self.screen();
            if screen.contains(text) || Instant::now() >= deadline {
                return screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn the_init_line_is_typed_at_the_first_resting_prompt() {
    let pane = start(r#"printf 'u@h:~$ '; read l; echo "GOT:$l"; sleep 5"#);
    let screen = pane.wait_for("GOT:echo hi", Duration::from_secs(10));
    assert!(screen.contains("GOT:echo hi"), "{screen}");
}

#[test]
fn typing_before_the_prompt_stops_the_init_line() {
    // The program waits for the user's line first, and only then rests at a prompt.
    let pane = start(r#"read a; echo "USER:$a"; printf 'u@h:~$ '; read l; echo "GOT:$l"; sleep 5"#);
    pane.terminal.input(b"ls\r");
    let screen = pane.wait_for("USER:ls", Duration::from_secs(10));
    assert!(screen.contains("USER:ls"), "{screen}");
    let screen = pane.wait_for("GOT:", Duration::from_millis(800));
    assert!(!screen.contains("GOT:"), "{screen}");
}

#[test]
fn a_terminal_that_never_started_ends_at_once() {
    let (wake, woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
    let terminal = Terminal::not_started(size, *ThemeId::Graphite.terminal(), wake).expect("pty");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !woken.is_closed() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(woken.is_closed());
    assert_eq!(terminal.exit_code(), Some(1));
    // Typing into it goes nowhere and breaks nothing.
    terminal.input(b"ls\r");
}

#[test]
fn the_last_words_are_read_before_the_exit_is_told() {
    // ssh prints why it ended and exits at once: the exit must not overtake that line.
    for _ in 0..20 {
        let pane = start(r#"printf 'u@h: Permission denied (publickey).\r\n'; exit 255"#);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pane.woken.is_closed() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(pane.woken.is_closed());
        let tail = pane.terminal.output_tail().unwrap_or_default();
        assert!(tail.contains("Permission denied"), "{tail:?}");
    }
}
