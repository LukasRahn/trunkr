# Native Linux packages

These are prototype packages for #35, a Debian package and an AppImage. Both run **Manifold Native** alongside Electron:
`manifold-native` is the package, executable and desktop entry name. It never replaces
Electron's `manifold` package or writes into Electron's data folder.

## Build

On Debian/Ubuntu with the app's existing Linux build dependencies, install the packaging tools:

```sh
sudo apt-get install build-essential python3 dpkg-dev
cargo build --release --locked -p manifold -p manifold_askpass -p manifold_holder
bash ci/linux/package.sh 0.0.0 "${CARGO_TARGET_DIR:-target}/release" target/linux-package
```

Use the app version from `crates/app/Cargo.toml` (currently `0.0.0`). Both release binaries
are required. The script supports native `amd64` and `arm64` hosts and rejects mismatched ELF
binaries. It needs no root privileges. Only the two binaries and the explicit desktop, icon and
copyright resources are packaged; no build directory, source tree or developer configuration.

Linked library requirements, including minimum versions, come from `dpkg-shlibdeps`. Graphics
libraries loaded dynamically, fonts, OpenSSH, certificates, URL-opening tools and the browser
pane's sandbox (`bubblewrap`, `xdg-dbus-proxy`; without them there is no browser pane) are
additional runtime dependencies. The package targets the distribution used to build it; a build
on a newer distribution is not promised to run on an older one. A working Vulkan driver is also
required (e.g. the distribution's Mesa Vulkan package or the GPU vendor's driver).

## CI

Every Linux CI run tests the package builder using small ELF fixtures and real `dpkg` tools.
The normal workspace tests and clippy still run. To also build and package the actual release
binaries, dispatch the workflow on the desired branch:

```sh
gh workflow run ci.yml --ref feat/35-linux-packages -f linux_package=true
```

Download the **manifold-linux-packages** artifact from that run: the `.deb` and the `.AppImage`.
Artifacts expire after three days.
This does not publish a release, update the feed or run a macOS job.

For arm64, the whole Linux job runs on GitHub's arm64 runner, on request:

```sh
gh workflow run ci.yml --ref <branch> -f linux_arm64=true -f linux_package=true
```

With `-f gui=true` as well, it starts the app under Xvfb there and keeps the screenshots.

## Install and remove

On a compatible Debian/Ubuntu desktop, from the folder containing the downloaded artifact:

```sh
sudo apt install ./manifold-native_0.0.0_amd64.deb
manifold-native
sudo apt remove manifold-native
```

For arm64, use the `_arm64.deb` built on an arm64 host. The app and its helpers
`manifold-askpass` and `manifold-holder` are siblings in `/usr/bin`, as the app's lookup requires.
The desktop launcher is **Manifold Native**. Configuration stays in `$XDG_CONFIG_HOME/manifold-native` (or
`~/.config/manifold-native`), separate from Electron's `manifold` directory. Uninstalling keeps
user configuration. Stored secrets (SSH passwords, the account session, sync) need a running
Secret Service such as GNOME Keyring, which the package recommends; they share Electron's
keyring entry, so either app reads what the other stored. Do not run the GUI as root.

### Delete your data too

`apt` cannot ask, and a package script does not touch home folders, so `apt remove` keeps your
data. To delete it as well, quit Manifold Native and run this first, as yourself (not with `sudo`):

```sh
manifold-native --delete-user-data
sudo apt remove manifold-native
```

It deletes `~/.config/manifold-native` (config, sealed secrets, trust list, sync vaults),
`~/.manifold` (Claude login profiles with their logins, transcripts and memory, and the prompt
queues; shared with the Electron app) and the Pulse hook in `~/.claude` (or `$CLAUDE_CONFIG_DIR`),
taking its registration out of Claude Code's `settings.json` first. It keeps Electron's
`~/.config/manifold`, the keyring entry (shared with Electron) and your account and Sync vault on
the server. It refuses while the app runs. Exit code 0: all deleted; 1: something stayed (listed
on stderr); 2: nothing deleted. On Windows the uninstaller asks and runs the same command.

## AppImage

`bash ci/linux/appimage.sh VERSION BIN_DIR OUT_DIR` packs the same two binaries for the host's
architecture (`x86_64` or `aarch64`, which also ends the file name). It downloads `appimagetool`
and the AppImage runtime, both pinned by hash. Run it with:

```sh
chmod +x manifold-native-0.0.0-x86_64.AppImage
./manifold-native-0.0.0-x86_64.AppImage
```

It needs FUSE, or `APPIMAGE_EXTRACT_AND_RUN=1` in front. It bundles no libraries: the host needs
the deb's runtime dependencies, and it is not promised to run on a distribution older than the
one it was built on. It updates nothing and registers no desktop entry.

## Verify the builder

```sh
python3 ci/linux/test_package.py
MANIFOLD_APPIMAGE=1 python3 ci/linux/test_package.py  # adds the AppImage, downloads its tools
```

The tests compile fixtures, package them, inspect metadata and root ownership, extract and run
the binaries, check the precise payload and modes, and exercise invalid versions, missing
helpers, non-ELF files, wrong architecture and repeated builds. They do not install a package
or touch a user's configuration.

## Still open in #35

- Linux desktop smoke tests on actual X11/Wayland sessions and distro/GPU combinations.
- KWallet: read and written like Electron does, on kwalletd5 and on kwalletd6 with ksecretd
  behind it (`scripts/kwallet-test.sh [5|6]`, weekly in `real-secrets.yml`), but not run on a
  real Plasma desktop yet. Elsewhere it shares Electron's Secret Service entry (#141).
- macOS chrome, menu, fonts, packaging and testing strategy; the Keychain code is compiled but
  has not run on a Mac.

Linux and macOS stay on Electron for the Windows-first switch-over described in #36. This
package does not change that decision.
