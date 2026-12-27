# Linux packages

A Debian package and an AppImage of the app. The package, the executable and the desktop entry are
called `trunkr`, the launcher Trunkr.

## Build

On Debian/Ubuntu, with Rust and the packages of the [README](../../README.md#build-from-source):

```sh
sudo apt-get install python3 dpkg-dev
cargo build --release --locked -p trunkr -p trunkr_askpass -p trunkr_holder --features trunkr/webkit
bash ci/linux/package.sh 0.0.0 "${CARGO_TARGET_DIR:-target}/release" target/linux-package
```

Use the app version from `crates/app/Cargo.toml` (currently `0.0.0`). All three release binaries
are required. The script supports native `amd64` and `arm64` hosts and rejects mismatched ELF
binaries. The feature `webkit` is the browser panes; a build without it has none and needs no WebKit.
The script needs no root privileges. Only the binaries and the explicit desktop, icon, licence and
copyright resources are packaged; no build directory, source tree or developer configuration.

Linked library requirements, including minimum versions, come from `dpkg-shlibdeps`. Graphics
libraries loaded dynamically, fonts, OpenSSH, certificates, URL-opening tools and the browser
pane's sandbox (`bubblewrap`, `xdg-dbus-proxy`; without them there is no browser pane) are
additional runtime dependencies. The package targets the distribution used to build it; a build
on a newer distribution is not promised to run on an older one. A working Vulkan driver is also
required (e.g. the distribution's Mesa Vulkan package or the GPU vendor's driver).

## Wayland

Trunkr runs in a Wayland session as it is, and draws the window's buttons and edges itself where
the desktop draws none (GNOME). Its browser panes need X11: there, start it through XWayland to
have them.

```sh
WAYLAND_DISPLAY= trunkr
```

## Install and remove

On a compatible Debian/Ubuntu desktop, from the folder with the package:

```sh
sudo apt install ./trunkr_0.0.0_amd64.deb
trunkr
sudo apt remove trunkr
```

For arm64, use the `_arm64.deb` built on an arm64 host. The app and its helpers
`trunkr-askpass` and `trunkr-holder` are siblings in `/usr/bin`, as the app's lookup requires.
Uninstalling keeps user configuration. Stored secrets (SSH passwords, the account session, sync)
need a running Secret Service such as GNOME Keyring, which the package recommends, or KWallet. Do
not run the GUI as root.

`apt remove` does not end the terminals that Trunkr keeps running after it is quit, nor the agents
in them. Quit Trunkr and end them first, as yourself (not with `sudo`):

```sh
trunkr --end-kept-terminals
```

### Delete your data too

`apt` cannot ask, and a package script does not touch home folders, so `apt remove` keeps your
data. To delete it as well, quit Trunkr and run this first, as yourself (not with `sudo`); it ends
the kept terminals too:

```sh
trunkr --delete-user-data
sudo apt remove trunkr
```

It deletes the app's data folder in `$XDG_CONFIG_HOME` or `~/.config` (config, sealed secrets,
trust list, sync vaults), its folder in your home folder (Claude login profiles with their logins,
transcripts and memory, and messages that wait for an agent) and the Pulse hook in `~/.claude` (or
`$CLAUDE_CONFIG_DIR`), taking its registration out of Claude Code's `settings.json` first; and the
same places of an install under the app's former name. It keeps the keyring entry and your account
and Sync vault on the server. It refuses while the app runs.
Exit code 0: all deleted; 1: something stayed (listed on stderr); 2: nothing deleted. On Windows
the uninstaller asks and runs the same command.

## AppImage

`bash ci/linux/appimage.sh VERSION BIN_DIR OUT_DIR` packs the same binaries for the host's
architecture (`x86_64` or `aarch64`, which also ends the file name). It downloads `appimagetool`
and the AppImage runtime, both pinned by hash. Run it with:

```sh
chmod +x trunkr-0.0.0-x86_64.AppImage
./trunkr-0.0.0-x86_64.AppImage
```

It needs FUSE, or `APPIMAGE_EXTRACT_AND_RUN=1` in front. It bundles no libraries: the host needs
the deb's runtime dependencies, and it is not promised to run on a distribution older than the
one it was built on. It updates nothing and registers no desktop entry.

## Verify the builder

```sh
python3 ci/linux/test_package.py
TRUNKR_APPIMAGE=1 python3 ci/linux/test_package.py  # adds the AppImage, downloads its tools
```

The tests compile fixtures, package them, inspect metadata and root ownership, extract and run
the binaries, check the precise payload and modes, and exercise invalid versions, missing
helpers, non-ELF files, wrong architecture and repeated builds. They do not install a package
or touch a user's configuration.

## Not checked yet

- A real desktop with its graphics driver. It was run with Mesa's software driver only: on X11
  with Openbox, and on Wayland in Weston, which draws no frame around a window.
- KWallet on a real Plasma desktop (the code follows Chromium's names there).
