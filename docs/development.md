# Development

## Build and check

```sh
node scripts/conpty.mjs target/debug target/release   # Windows, once: the tests need it
cargo build --workspace --release   # the app and its helpers, side by side
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

What each system needs for a build is in the [README](../README.md#build-from-source). On Linux add
`--features trunkr/webkit` to build, test and clippy for the browser panes. On a Mac without Xcode
add `--features gpui_platform/runtime_shaders`: without it a build compiles gpui's shaders with
Xcode's `metal`.

The scripts around the app have tests of their own, which need Node.js 22:

```sh
npm ci --prefix ci/installer      # Windows, once: the installer's tests need its templates
node --test ci/installer/*.test.mjs crates/pulse/*.test.mjs scripts/*.test.mjs
```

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

Five scripts play the whole app in a virtual display and check what came of it:

```sh
cargo build --workspace --features trunkr/webkit   # a debug build
play() { xvfb-run -a -s "-screen 0 1280x800x24" bash "ci/$1/run.sh" target/debug/trunkr; }
play scenarios      # the window: tabs, projects, worktrees, Git, search, the overview, Library, an agent as a chat
play agent-run      # Claude Code, Codex and OpenCode in panes: status, tools, a hand-off, a limit
play account-run    # an account from sign-up to deletion, and two devices that sync
play library-run    # a skill and a plugin installed, and Claude Code has them
play restart        # closed or killed while agents work, and started again: who worked on, who goes on, who waits
```

Play them in a container or a virtual machine, not in your own session. No run uses a real login:
each start of the app has a fresh home and talks to fake servers on 127.0.0.1 (ports 8787 to 8794).
Only npm is asked, for the agents, and GitHub, for the Library's files. They need `xvfb`, `xauth`,
`imagemagick`, Mesa's Vulkan driver, `git`, `curl`, `python3`, `dbus`, `gnome-keyring` and
Node.js 22 with npm; `restart` also `openbox` and `wmctrl`, to close the window.

A run ends with exit code 1 when a check failed. Its lines, pictures and logs are in a folder of its
name where it was started, and the top of its `run.sh` says what is played. A scenario is a text
file of steps (`ci/scenarios/projects.txt`): `ci/scenarios/run.sh <app> <file>` plays that one alone.
Beside it may lie its config (`.json`) or a script that makes its home (`.sh`), and more words for the
app (`.args`). `node ci/restart/run.mjs <app> <case>` plays one end alone, on Windows too.

## The UI gallery

`--gallery` opens every UI building block (buttons, checkboxes, text fields, selects, menus,
dialogs, tooltips, flashes, lists) in all its states instead of the terminals. Its open states come
through `--actions "gallery::OpenConfirm"` and the like (see `crates/app/src/gallery.rs`).

## Measure (Windows)

```powershell
cargo build --release
.\bench\measure.ps1   # automatic
```

## Packages and the update

- **Linux:** a Debian package and an AppImage. [Linux packaging](../ci/linux/README.md) has the
  commands and what is not checked yet.
- **Windows:** `ci/installer` holds the installer. The [update test](../ci/installer/update-test/README.md)
  builds it twice, under a name of its own, and lets the older app update itself to the newer one.
- **macOS:** `ci/macos/dmg.sh` makes the dmg, and `ci/macos/update-run.sh` is the update test there.

The releases are built from this repository's tags and signed with a key that is not in it. The app
takes an update only with that signature (`crates/update`).
