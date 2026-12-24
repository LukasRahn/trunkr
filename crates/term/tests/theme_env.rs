//! #682: a program in a pane learns from `COLORFGBG` whether the app's theme is light or dark,
//! as it was when the pane started. A shell script stands in for the program.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use manifold_core::palette::ThemeId;
use manifold_term::{SpawnSpec, Terminal, WindowSize};

/// What a program started in `theme` reads from `COLORFGBG`, as the screen shows it.
fn colorfgbg_in(theme: ThemeId) -> String {
    let spec = SpawnSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), r#"printf '[%s]\n' "$COLORFGBG"; sleep 5"#.into()],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
    };
    let (wake, _woken) = async_channel::bounded(1);
    let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
    let terminal = Terminal::spawn(size, &spec, *theme.terminal(), wake, None).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let frame = terminal.frame();
        let screen: String = frame
            .rows
            .into_iter()
            .map(|r| r.segments.into_iter().map(|s| s.text).collect::<String>() + "\n")
            .collect();
        // Only a whole line: the pty may have delivered just its start (`[0;de`).
        if let Some(line) =
            screen.lines().map(str::trim).find(|l| l.starts_with('[') && l.ends_with(']'))
        {
            return line.to_owned();
        }
        assert!(Instant::now() < deadline, "the program printed nothing:\n{screen}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_program_in_a_light_theme_reads_a_light_background() {
    assert_eq!(colorfgbg_in(ThemeId::Light), "[0;default;15]");
    assert_eq!(colorfgbg_in(ThemeId::SolarizedLight), "[0;default;15]");
}

#[test]
fn a_program_in_a_dark_theme_reads_a_dark_background() {
    assert_eq!(colorfgbg_in(ThemeId::Graphite), "[15;default;0]");
    assert_eq!(colorfgbg_in(ThemeId::Nord), "[15;default;0]");
}
