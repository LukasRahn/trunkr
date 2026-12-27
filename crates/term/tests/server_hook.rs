//! What Claude Code's hooks on a server print where no tmux is: the first and the last line, which
//! Claude Code does not write itself, reach the terminal it runs in.
#![cfg(unix)]

use std::time::{Duration, Instant};

use trunkr_core::palette::ThemeId;
use trunkr_pulse::remote_hooks::{Tells, settings_json};
use trunkr_pulse::{Key, parse_pulse_osc};
use trunkr_term::{SpawnSpec, Terminal, WindowSize};

#[test]
fn a_claude_without_tmux_says_that_it_started_and_that_it_ended() {
    let dir = tempfile::tempdir().unwrap();
    let settings: serde_json::Value =
        serde_json::from_str(&settings_json(Tells::StateAndNote)).unwrap();
    for (event, key) in [("SessionStart", Key::Ready), ("SessionEnd", Key::Idle)] {
        // The project's note comes before it at a start.
        let hook = settings["hooks"][event].as_array().unwrap().last().unwrap();
        let hook = hook["hooks"][0]["command"].as_str().unwrap();
        std::fs::write(dir.path().join("hook.sh"), hook).unwrap();
        // As Claude Code runs it: none of its streams is the terminal.
        let claude = "sh hook.sh </dev/null 2>&1 | cat >said; echo over; sleep 30";
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), claude.into()],
            cwd: dir.path().to_path_buf(),
            env: vec![("TMUX".into(), None)],
        };
        let (wake, _woken) = async_channel::bounded(1);
        let size = WindowSize { num_cols: 80, num_lines: 10, cell_width: 8, cell_height: 17 };
        let colours = *ThemeId::Graphite.terminal();
        let terminal = Terminal::spawn(size, &spec, colours, wake, None).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while !terminal.screen_rows().iter().any(|row| row.contains("over")) {
            assert!(Instant::now() < end, "{:?}", terminal.screen_rows());
            std::thread::sleep(Duration::from_millis(20));
        }
        let lines = terminal.take_pulse_lines();
        let keys: Vec<_> = lines.iter().map(|line| parse_pulse_osc(line).unwrap().key).collect();
        assert_eq!(keys, [Some(key)], "{event}: {lines:?}");
        assert_eq!(terminal.screen_rows()[0].trim(), "over", "it shows in the terminal");
        let said = std::fs::read_to_string(dir.path().join("said")).unwrap();
        assert!(said.starts_with(r#"{"suppressOutput":true"#), "{said}");
    }
}
