# Development

## Build and check

```sh
node scripts/conpty.mjs target/debug target/release   # Windows, once: the tests need it
cargo build --workspace --release   # the app and its helpers, side by side
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

These are what CI runs. On Linux add `--features trunkr/webkit` to build, test and clippy for the
browser panes; the packages it needs are in the README. On a Mac without Xcode, build the helpers alone
(`-p trunkr_askpass -p trunkr_holder`) and the app with the features in the README: the
workspace build compiles gpui's shaders with Xcode's `metal`.

## Run without touching your own setup

Settings live in the app's data folder in the OS config folder (`%APPDATA%` on Windows,
`~/Library/Application Support` on macOS, `~/.config` on Linux). The names of that folder and of
everything else the app stores are in `crates/core/src/names.rs`. A debug build has folders of its
own there and in your home folder (`Trunkr-dev`, `~/.trunkr-dev`), so it never opens what an
installed Trunkr keeps. Pass `--data-dir <folder>` to keep a test run away from those too.

A debug build then works in `<folder>/home` instead of your home folder too: its panes' shells,
git and agents find that one, without your logins and dotfiles. `TRUNKR_TEST_HOME=<folder>` names
another home, for a run and for the tests (which otherwise take one in the temp folder), and
`--real-home` keeps yours. A release build knows neither. In such a home the folders have an
installed Trunkr's names, and an older version's folders put there are taken over at the start as
an installed one takes them (`crates/config/src/rename.rs`).

## Options for testing

- `--panes N`: N panes in an even grid.
- `--run "<command>"`: typed into every pane.
- `--timing <file>`: startup timings.
- `--actions "workspace::SplitRight,workspace::NewTab,..."`: dispatched 400 ms apart, as if their
  keys were pressed.
- `--keys "e,c,h,o,enter"`: keys typed into this window after the actions, 150 ms apart, through
  gpui and never through the OS.
- `--window-size 600x400`.

## Scripted runs (Linux)

Four scripts play the whole app in a virtual display and check what came of it:

```sh
cargo build --workspace --features trunkr/webkit   # a debug build
play() { xvfb-run -a -s "-screen 0 1280x800x24" bash "ci/$1/run.sh" target/debug/trunkr; }
play scenarios      # the window: tabs, projects, worktrees, Git, search, Library
play agent-run      # Claude Code, Codex and OpenCode in panes: status, tools, a hand-off, a limit
play account-run    # an account from sign-up to deletion, and two devices that sync
play library-run    # a skill and a plugin installed, and Claude Code has them
```

Play them in a container or a virtual machine, not in your own session. No run uses a real login:
each start of the app has a fresh home and talks to fake servers on 127.0.0.1 (ports 8787 to 8794).
Only npm is asked, for the agents, and GitHub, for the Library's files. They need `xvfb`, `xauth`,
`imagemagick`, Mesa's Vulkan driver, `git`, `curl`, `python3`, `dbus`, `gnome-keyring` and
Node.js 22 with npm.

A run ends with exit code 1 when a check failed. Its lines, pictures and logs are in a folder of its
name where it was started, and the top of its `run.sh` says what is played. A scenario is a text
file of steps (`ci/scenarios/projects.txt`): `ci/scenarios/run.sh <app> <file>` plays that one alone.

## The UI gallery

`--gallery` opens every UI building block (buttons, checkboxes, text fields, selects, menus,
dialogs, tooltips, flashes, lists) in all its states instead of the terminals. Its open states come
through `--actions "gallery::OpenConfirm"` and the like (see `crates/app/src/gallery.rs`).

## Measure (Windows)

```powershell
cargo build --release
.\bench\measure.ps1   # automatic
```

## Linux packages

A Debian package and an AppImage can be built locally or as an opt-in CI artifact. See
[Linux packaging](../ci/linux/README.md) for build, install and test commands and current
limitations.
