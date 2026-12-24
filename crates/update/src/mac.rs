//! The macOS install (Electron's `shared/mac-self-update.ts` and `main/mac-self-update-io.ts` at
//! #1116): the app is ad-hoc signed, so no system updater installs over it, and the app replaces
//! itself. The dmg is downloaded and checked against the signed manifest like the Windows
//! installer ([`crate::updater`]); then the app bundle is copied out of it into a staging folder
//! beside the running bundle, checked to be the signed release, and swapped in by a small detached
//! shell helper once this process is gone. The bridge to the new name (#1125): a dmg may hold
//! `Trunkr.app` with the bundle id `dev.trunkr.app` instead, which goes in under its own name on
//! "Restart & update" only, and the running `Manifold.app` goes ([`swap_destination`]). Where the
//! app cannot replace itself (not in an Applications folder, not writable, run from the dmg), the
//! verified dmg is opened in Finder.
//!
//! What decides is here and compiled everywhere, so CI's own runners test it; the tools (`hdiutil`,
//! `ditto`, `plutil`) are called in [`io`], on macOS only, by absolute path with an argv, never
//! through a shell. Trust, in order: the signature (the feed), the bytes (the dmg), and the bundle
//! copied out of it ([`staged_bundle_verdict`], again right before the swap). What this does NOT
//! defend against: a process of this user can rewrite `/Applications/Manifold.app` directly, so it
//! can also tamper with the staging folder between the checks and the swap.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::manifest::is_strictly_newer;

/// The hidden staging folder, NEXT TO the running bundle: the swap is then two renames on one
/// volume, which are atomic (a temp folder can be another APFS volume).
pub const UPDATE_DIR_NAME: &str = ".manifold-update";

/// The bundle id the app has under its new name (#1123): an update may swap it in for the running
/// app's own one, and nothing else.
pub const SUCCESSOR_BUNDLE_ID: &str = "dev.trunkr.app";

/// The new name's bundle, which a bundle of [`SUCCESSOR_BUNDLE_ID`] goes in as.
pub const SUCCESSOR_BUNDLE_NAME: &str = "Trunkr.app";

/// The bundles a release's dmg may hold, looked for in this order ([`bundle_in_dmg`]).
pub const DMG_BUNDLE_NAMES: [&str; 2] = [SUCCESSOR_BUNDLE_NAME, "Manifold.app"];

/// The app bundle in a mounted dmg: the first of [`DMG_BUNDLE_NAMES`] that is a folder there (a
/// link is none). Which app it is, the bundle's own `Info.plist` says ([`staged_bundle_verdict`]).
pub fn bundle_in_dmg(mount: &Path) -> Option<PathBuf> {
    DMG_BUNDLE_NAMES
        .iter()
        .map(|name| mount.join(name))
        .find(|at| fs::symlink_metadata(at).is_ok_and(|m| m.is_dir()))
}

/// Where a staged bundle goes: in place of the running bundle `target`, or, for the first bundle
/// of the new name ([`SUCCESSOR_BUNDLE_ID`] over another id), `Trunkr.app` beside it, so no
/// `Manifold.app` is left.
pub fn swap_destination(target: &Path, own_id: &str, staged_id: &str) -> PathBuf {
    if staged_id == SUCCESSOR_BUNDLE_ID && own_id != SUCCESSOR_BUNDLE_ID {
        target.with_file_name(SUCCESSOR_BUNDLE_NAME)
    } else {
        target.to_path_buf()
    }
}

/// The running `.app` bundle, from the executable's path and nothing else:
/// `/X/Name.app/Contents/MacOS/<exe>` gives `/X/Name.app`. A relative path, a `.` or `..`, or a
/// bundle at the root gives `None`: the app then cannot replace itself.
pub fn app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    // The raw segments: `components()` drops a `.` inside the path.
    let text = exe.to_str()?;
    if !exe.is_absolute() || text.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let name = bundle.file_name()?.to_str()?;
    let ok = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && name.len() > 4
        && name.ends_with(".app");
    // The staging folder goes beside the bundle: its parent must be a folder, not the root.
    let parent = bundle.parent()?;
    (ok && parent != Path::new("/")).then(|| bundle.to_path_buf())
}

/// Why this run cannot replace its own bundle; it then opens the verified dmg instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenDmg {
    NotABundle,
    /// Gatekeeper's App Translocation: a random read-only copy, not the user's app.
    Translocated,
    /// Started out of the (read-only) dmg.
    MountedImage,
    /// Somebody's own layout: only `/Applications` and `~/Applications` are rearranged.
    NotInApplications,
    NotWritable,
}

/// Whether this run may swap its bundle, or why not ([`OpenDmg`]).
pub fn self_install_mode(
    bundle: Option<&Path>,
    home: &Path,
    is_writable: impl Fn(&Path) -> bool,
) -> Result<(), OpenDmg> {
    let bundle = bundle.ok_or(OpenDmg::NotABundle)?;
    let text = bundle.to_string_lossy();
    if text.contains("/AppTranslocation/") {
        return Err(OpenDmg::Translocated);
    }
    if bundle.starts_with("/Volumes") {
        return Err(OpenDmg::MountedImage);
    }
    let parent = bundle.parent().ok_or(OpenDmg::NotABundle)?;
    let home_apps = home.join("Applications");
    let home_ok = home.is_absolute() && home != Path::new("/") && parent == home_apps;
    if parent != Path::new("/Applications") && !home_ok {
        return Err(OpenDmg::NotInApplications);
    }
    // Both: the folder (the staging folder lives there) and the bundle (moving a folder to
    // another parent rewrites its `..`). An admin's install run by a standard user fails here.
    if !is_writable(parent) || !is_writable(bundle) {
        return Err(OpenDmg::NotWritable);
    }
    Ok(())
}

/// The file in the staging folder a stager writes last, holding the version it copied: the copy is
/// whole. Every run of a bundle (one per data folder) stages into the same folder.
pub const STAGED_MARKER: &str = "staged-version";

/// The staging folder of a bundle and what goes in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagingPaths {
    /// `<parent>/.manifold-update`, shared by every run of the bundle. Nothing in it is ever
    /// deleted where it is ([`discard`]), and what a process works on there carries its pid
    /// ([`clear_leftovers`]): no other run touches it while that process runs (#917).
    pub root: PathBuf,
    /// The new bundle, only ever a whole, checked copy: copied and checked under a name of its
    /// stager's own first ([`stage`]).
    pub incoming: PathBuf,
}

pub fn staging_paths(bundle: &Path) -> StagingPaths {
    let root = bundle.parent().unwrap_or(Path::new("/")).join(UPDATE_DIR_NAME);
    StagingPaths { incoming: root.join("incoming.app"), root }
}

/// The pid of the process a name in the staging folder belongs to: a stager's copy in progress
/// (`incoming-<pid>.app`), a swap helper's old bundle (`previous-<pid>.app`), something on its
/// way out (`gone-<pid>-<n>`).
fn owner(name: &str) -> Option<u32> {
    let app = |prefix: &str| name.strip_prefix(prefix).and_then(|r| r.strip_suffix(".app"));
    let gone = name.strip_prefix("gone-").and_then(|r| r.split('-').next());
    app("incoming-").or_else(|| app("previous-")).or(gone)?.parse().ok()
}

/// Removes `path` without ever deleting it where it is: renamed to a name of this process first,
/// so another run's `mv` of it gets it whole or finds nothing (#917). Nothing there is no error.
/// Once renamed the path is free: what of it cannot be deleted stays under this process's name,
/// for a later cleanup ([`clear_leftovers`]).
pub fn discard(path: &Path) -> std::io::Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let Some(parent) = path.parent() else { return Ok(()) };
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let gone = parent.join(format!("gone-{}-{n}", std::process::id()));
    if let Err(e) = fs::rename(path, &gone) {
        return if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) };
    }
    let _ = if fs::symlink_metadata(&gone).is_ok_and(|m| m.is_dir()) {
        fs::remove_dir_all(&gone)
    } else {
        fs::remove_file(&gone)
    };
    Ok(())
}

/// Stages `version` beside the bundle: `copy` fills a folder of this process's own (`pid`),
/// `verify` checks a bundle where it is. The copy goes to `incoming.app` only once checked, so
/// that path only ever holds a whole release, and the marker follows; what was there is moved out
/// first. Another run that put its copy there meanwhile is taken if it is this release (#917).
pub fn stage(
    paths: &StagingPaths,
    version: &str,
    pid: u32,
    copy: impl FnOnce(&Path) -> Result<(), String>,
    verify: impl Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let marker = paths.root.join(STAGED_MARKER);
    // The marker first: a run about to swap in what is there no longer takes it as whole.
    let _ = fs::remove_file(&marker);
    fs::create_dir_all(&paths.root).map_err(|e| format!("folder: {e}"))?;
    let own = paths.root.join(format!("incoming-{pid}.app"));
    // A copy is never made over an older one (`verify` reads only its `Info.plist`).
    discard(&own).map_err(|e| format!("clear: {e}"))?;
    let staged = (|| {
        copy(&own)?;
        verify(&own)?;
        discard(&paths.incoming).map_err(|e| format!("clear: {e}"))?;
        if fs::rename(&own, &paths.incoming).is_err() {
            verify(&paths.incoming)?;
        }
        fs::write(&marker, version).map_err(|e| format!("mark: {e}"))
    })();
    let _ = discard(&own);
    staged
}

/// What an interrupted install left in the staging folder `root` (a crash mid-copy, a helper that
/// gave up), removed once there is nothing newer: the marker, the shared copy (another run's
/// helper takes it whole or finds nothing), and what a process that is gone left under its own
/// name; never what one that runs (`alive`) works on. The folder goes once empty. `true` if
/// anything went. Run only while the bundle is in place ([`self_install_mode`] finds it
/// writable): a gone helper's old bundle is then never the user's only copy.
/// shortcut: an older helper's `previous.app` stays: it may be between its two moves, or hold the
/// user's app after a failed rollback; only a helper killed mid-swap leaves one.
pub fn clear_leftovers(root: &Path, alive: &dyn Fn(u32) -> bool) -> bool {
    let Ok(entries) = fs::read_dir(root) else { return false };
    let mut names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
    // The marker first: a copy without it is never taken as whole.
    names.sort_by_key(|n| n != STAGED_MARKER);
    let mut removed = false;
    for name in names {
        let Some(name) = name.to_str() else { continue };
        let left = match name {
            STAGED_MARKER | "incoming.app" => true,
            _ => owner(name).is_some_and(|pid| !alive(pid)),
        };
        removed |= left && discard(&root.join(name)).is_ok();
    }
    let _ = fs::remove_dir(root);
    removed
}

/// A bundle's `CFBundleShortVersionString` and `CFBundleIdentifier`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleInfo {
    pub version: String,
    pub bundle_id: String,
}

/// Why a staged bundle is not the release that was signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleRefusal {
    Unreadable,
    Version,
    BundleId,
    /// No [`STAGED_MARKER`] for this version: still being copied, or replaced by another run.
    Unfinished,
}

/// The staged bundle must BE the signed release: its version, still newer than what runs, and the
/// running app's own bundle id or the new name's ([`SUCCESSOR_BUNDLE_ID`]); never another app.
pub fn staged_bundle_verdict(
    found: Option<&BundleInfo>,
    expected: &BundleInfo,
    current_version: &str,
) -> Result<(), BundleRefusal> {
    let found = found.ok_or(BundleRefusal::Unreadable)?;
    if found.version != expected.version || !is_strictly_newer(&found.version, current_version) {
        return Err(BundleRefusal::Version);
    }
    let own = found.bundle_id == expected.bundle_id;
    if expected.bundle_id.is_empty() || !(own || found.bundle_id == SUCCESSOR_BUNDLE_ID) {
        return Err(BundleRefusal::BundleId);
    }
    Ok(())
}

/// A copy in the staging folder that may be swapped in, or taken as staged by another run: its
/// marker (`marker`, the [`STAGED_MARKER`] file's text) names the release, and the bundle is it.
/// Its `Info.plist` alone says nothing: `ditto` copies it long before the executable (#414).
pub fn finished_copy_verdict(
    marker: Option<&str>,
    found: Option<&BundleInfo>,
    expected: &BundleInfo,
    current_version: &str,
) -> Result<(), BundleRefusal> {
    if marker.map(str::trim) != Some(expected.version.as_str()) {
        return Err(BundleRefusal::Unfinished);
    }
    staged_bundle_verdict(found, expected, current_version)
}

/// The swap helper (Electron's, but for its first line). A CONSTANT: every value arrives as a
/// positional argument, so no path is ever shell text; absolute tool paths, so the app's `PATH`
/// cannot substitute another `mv`.
///
///   $1 pid to wait for   $2 target bundle   $3 staged bundle   $4 staging root
///   $5 relaunch 1/0      $6 log file        $7 wait ticks (0.2 s each)
///   $8 the opener (`/usr/bin/open`; another only in a test)
///   $9 where the new bundle goes: the target, or `Trunkr.app` beside it ([`swap_destination`])
///
/// It ignores HUP/INT/TERM (a signal between the two renames would leave no app), waits for the
/// app to be gone (and gives up without reopening: it still runs), moves the old bundle aside and
/// the new one in, moves the old one back if that fails, and, when a relaunch was asked for,
/// reopens the new bundle where it went or the old one where nothing was swapped. A new bundle
/// under another name goes in FIRST and the old one goes after, so the folder never holds no app;
/// a bundle already at that name is never replaced. Nor is the new bundle left inside one that
/// came up between the check and the move (`mv` moves into a folder): it is moved back. The old
/// bundle goes to a name with the helper's own pid, and only that and the marker are removed
/// after: another run may be staging in the folder (#917).
///
/// A log it cannot write to becomes `/dev/null`: a failed redirection on `exec` (a special
/// built-in) ends the shell, which would then neither swap nor reopen; one on `true` does not.
pub const SWAP_SCRIPT: &str = r#"out=$6; true 2>/dev/null >>"$out" || out=/dev/null
exec >>"$out" 2>&1
trap '' HUP INT TERM
log() { printf "%s [mac-swap] %s\n" "$(/bin/date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }
target=$2; root=$4; relaunch=$5; opener=$8; dest=$9
old="$root/previous-$$.app"
reopen() { if [ "$relaunch" = 1 ]; then "$opener" "$1"; fi; }
i=0
while kill -0 "$1" 2>/dev/null; do
  i=$((i+1))
  if [ "$i" -gt "$7" ]; then log "app still running - not swapping"; exit 1; fi
  /bin/sleep 0.2
done
if [ ! -d "$3" ]; then log "no staged app - not swapping"; reopen "$target"; exit 1; fi
if [ -e "$old" ]; then /bin/rm -rf "$old"; fi
if [ "$dest" != "$target" ]; then
  if [ -e "$dest" ] || [ -L "$dest" ]; then log "$dest is there already - not swapping"; reopen "$target"; exit 1; fi
  if ! /bin/mv "$3" "$dest"; then log "could not move the new app in - not swapping"; reopen "$target"; exit 1; fi
  inside="$dest/${3##*/}"
  if [ -e "$inside" ] || [ -L "$inside" ]; then
    /bin/mv "$inside" "$3"; log "$dest came up meanwhile - not swapping"; reopen "$target"; exit 1
  fi
  if ! /bin/mv "$target" "$old"; then log "could not move the old app aside - both stay"; fi
else
  if ! /bin/mv "$2" "$old"; then log "could not move the old app aside - not swapping"; reopen "$target"; exit 1; fi
  if ! /bin/mv "$3" "$2"; then
    if /bin/mv "$old" "$2"; then log "could not move the new app in - rolled back"; else log "ROLLBACK FAILED - the previous app is at $old"; fi
    reopen "$target"
    exit 1
  fi
fi
/bin/rm -f "$root/staged-version"
/bin/rm -rf "$old"
/bin/rmdir "$root" 2>/dev/null
log "swapped"
reopen "$dest"
exit 0"#;

/// 300 × 0.2 s: a minute for the app to finish quitting.
pub const WAIT_TICKS: u32 = 300;

/// The detached helper's program and arguments. `None` when the staging paths are not the
/// target's own, or `dest` is neither the target nor `Trunkr.app` beside it, so a mixed-up pair can
/// never become an `mv` of an unrelated folder.
#[allow(clippy::too_many_arguments)]
pub fn swap_command(
    pid: u32,
    target: &Path,
    dest: &Path,
    paths: &StagingPaths,
    relaunch: bool,
    log_file: &Path,
    wait_ticks: u32,
    opener: &Path,
) -> Option<(PathBuf, Vec<String>)> {
    let own = app_bundle_from_exe(&target.join("Contents/MacOS/x"))?;
    if own != target || staging_paths(target) != *paths || pid == 0 {
        return None;
    }
    // As strings, as the script compares them: a path that is only the same to `Path` is refused.
    let successor = target.with_file_name(SUCCESSOR_BUNDLE_NAME);
    if dest.as_os_str() != target.as_os_str() && dest.as_os_str() != successor.as_os_str() {
        return None;
    }
    let s = |p: &Path| p.to_str().map(str::to_owned);
    let args = vec![
        "-c".to_owned(),
        SWAP_SCRIPT.to_owned(),
        "manifold-update-swap".to_owned(),
        pid.to_string(),
        s(target)?,
        s(&paths.incoming)?,
        s(&paths.root)?,
        if relaunch { "1" } else { "0" }.to_owned(),
        s(log_file)?,
        wait_ticks.to_string(),
        s(opener)?,
        s(dest)?,
    ];
    Some((PathBuf::from("/bin/sh"), args))
}

/// The tools, on macOS only.
#[cfg(target_os = "macos")]
pub mod io {
    use std::ffi::OsStr;
    use std::io;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::time::{Duration, Instant};

    use super::BundleInfo;

    /// A tool that runs longer is ended: an `hdiutil` that hangs must not hold the update forever.
    const TOOL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

    fn run<I, S>(tool: &str, args: I) -> io::Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut child = Command::new(tool)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if child.try_wait()?.is_some() {
                let out = child.wait_with_output()?;
                return if out.status.success() {
                    Ok(out)
                } else {
                    Err(io::Error::other(format!("{tool} failed: {}", out.status)))
                };
            }
            if start.elapsed() > TOOL_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other(format!("{tool} timed out")));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn plist_value(plist: &Path, key: &str) -> io::Result<String> {
        let args = [OsStr::new("-extract"), OsStr::new(key), OsStr::new("raw"), OsStr::new("-o")];
        let out =
            run("/usr/bin/plutil", args.into_iter().chain([OsStr::new("-"), plist.as_os_str()]))?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// A bundle's version and id from its `Info.plist`; `None` when either cannot be read.
    pub fn bundle_info(bundle: &Path) -> Option<BundleInfo> {
        let plist = bundle.join("Contents/Info.plist");
        let version = plist_value(&plist, "CFBundleShortVersionString").ok()?;
        let bundle_id = plist_value(&plist, "CFBundleIdentifier").ok()?;
        Some(BundleInfo { version, bundle_id })
    }

    /// A mounted dmg; detached when dropped.
    pub struct Mount {
        point: PathBuf,
    }

    impl Mount {
        pub fn path(&self) -> &Path {
            &self.point
        }
    }

    impl Drop for Mount {
        fn drop(&mut self) {
            detach(&self.point);
        }
    }

    fn detach(point: &Path) {
        if run("/usr/bin/hdiutil", [OsStr::new("detach"), point.as_os_str()]).is_err() {
            let _ = run(
                "/usr/bin/hdiutil",
                [OsStr::new("detach"), OsStr::new("-force"), point.as_os_str()],
            );
        }
        // Never a recursive remove: if the image is still mounted there, it would walk into it.
        let _ = std::fs::remove_dir(point);
    }

    /// Mounts `dmg` read-only at a fresh folder of its own, out of Finder's sidebar. `-noverify`:
    /// its bytes were checked against the signed SHA-512 already, which is stronger.
    pub fn attach(dmg: &Path) -> io::Result<Mount> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let point =
            std::env::temp_dir().join(format!("manifold-dmg-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&point)?;
        let args = ["attach", "-nobrowse", "-readonly", "-noautoopen", "-noverify", "-mountpoint"];
        let attached = run(
            "/usr/bin/hdiutil",
            args.iter().map(OsStr::new).chain([point.as_os_str(), dmg.as_os_str()]),
        );
        match attached {
            Ok(_) => Ok(Mount { point }),
            Err(e) => {
                // A failed or timed-out attach may still have mounted it.
                detach(&point);
                Err(e)
            }
        }
    }

    /// Copies a bundle with its attributes (no quarantine is added: the dmg was written by this
    /// process, and `ditto` copies none the source does not have).
    pub fn copy_bundle(from: &Path, to: &Path) -> io::Result<()> {
        run("/usr/bin/ditto", [from.as_os_str(), to.as_os_str()]).map(drop)
    }

    /// Whether process `pid` runs (another user's too: `EPERM` is a process).
    pub fn alive(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
        // SAFETY: signal 0 sends nothing; it only asks whether the process exists.
        let found = pid > 0 && unsafe { libc::kill(pid, 0) } == 0;
        found || (pid > 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
    }

    pub fn is_writable(path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `c` is a valid NUL-terminated path for the duration of the call.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }

    /// Starts `program` in a process group of its own, outliving this process, its output
    /// discarded (the helper writes its own log).
    pub fn spawn_detached(program: &Path, args: &[String]) -> io::Result<()> {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
    }

    /// Opens the verified dmg in Finder, for the drag to Applications.
    pub fn open_dmg(dmg: &Path) -> io::Result<()> {
        run("/usr/bin/open", [dmg.as_os_str()]).map(drop)
    }
}

/// Unix paths throughout, as macOS has them: Linux runs these too, Windows has no such paths.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn the_bundle_comes_from_the_executable_only() {
        let exe = p("/Applications/Manifold.app/Contents/MacOS/manifold-native");
        assert_eq!(app_bundle_from_exe(&exe), Some(p("/Applications/Manifold.app")));
        for bad in [
            "Applications/Manifold.app/Contents/MacOS/x",
            "/Applications/../Manifold.app/Contents/MacOS/x",
            "/Applications/./Manifold.app/Contents/MacOS/x",
            "/Manifold.app/Contents/MacOS/x",
            "/Applications/Manifold/Contents/MacOS/x",
            "/Applications/.app/Contents/MacOS/x",
            "/Applications/Manifold.app/Contents/Resources/x",
            "/usr/local/bin/manifold-native",
        ] {
            assert_eq!(app_bundle_from_exe(&p(bad)), None, "{bad}");
        }
    }

    #[test]
    fn only_a_writable_bundle_in_an_applications_folder_is_swapped() {
        let home = p("/Users/u");
        let yes = |_: &Path| true;
        let mode = |b: &str| self_install_mode(Some(&p(b)), &home, yes);
        assert_eq!(mode("/Applications/Manifold.app"), Ok(()));
        assert_eq!(mode("/Users/u/Applications/Manifold.app"), Ok(()));
        assert_eq!(mode("/Users/u/tools/Manifold.app"), Err(OpenDmg::NotInApplications));
        assert_eq!(mode("/Applications/Tools/Manifold.app"), Err(OpenDmg::NotInApplications));
        assert_eq!(mode("/Volumes/Manifold/Manifold.app"), Err(OpenDmg::MountedImage));
        let translocated = "/private/var/folders/x/AppTranslocation/ABC/d/Manifold.app";
        assert_eq!(mode(translocated), Err(OpenDmg::Translocated));
        assert_eq!(self_install_mode(None, &home, yes), Err(OpenDmg::NotABundle));
        let bundle = p("/Applications/Manifold.app");
        let only_folder = |q: &Path| q == Path::new("/Applications");
        assert_eq!(self_install_mode(Some(&bundle), &home, only_folder), Err(OpenDmg::NotWritable));
        // No home: only /Applications counts.
        let root_home = |b: &str| self_install_mode(Some(&p(b)), Path::new("/"), yes);
        assert_eq!(root_home("/Applications/Manifold.app"), Ok(()));
        assert_eq!(root_home("/Applications/x/Manifold.app"), Err(OpenDmg::NotInApplications));
    }

    #[test]
    fn staging_sits_beside_the_bundle() {
        let paths = staging_paths(&p("/Applications/Manifold.app"));
        assert_eq!(paths.root, p("/Applications/.manifold-update"));
        assert_eq!(paths.incoming, p("/Applications/.manifold-update/incoming.app"));
    }

    /// A bundle as `ditto` writes it: its `Info.plist` early, the executable last.
    fn bundle(at: &Path) {
        fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
        fs::write(at.join("Contents/Info.plist"), "plist").unwrap();
        fs::write(at.join("Contents/MacOS/Manifold"), "exe").unwrap();
    }

    fn whole(at: &Path) -> bool {
        at.join("Contents/Info.plist").exists() && at.join("Contents/MacOS/Manifold").exists()
    }

    fn names(root: &Path) -> Vec<String> {
        let entries = fs::read_dir(root).unwrap();
        let mut names: Vec<_> =
            entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// #917: another run's staging survives this run's cleanup of leftovers: what a running
    /// process works on stays whole where it is, the shared copy and the marker go as a whole,
    /// and what a process that is gone left goes too. Empty, the folder goes.
    #[test]
    fn the_cleanup_leaves_what_a_running_process_works_on() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(UPDATE_DIR_NAME);
        let (running, gone) = (7, 9);
        for name in ["incoming.app", "incoming-7.app", "previous-7.app", "incoming-9.app"] {
            bundle(&root.join(name));
        }
        bundle(&root.join(format!("gone-{gone}-0")));
        fs::write(root.join(STAGED_MARKER), "0.61.0").unwrap();
        assert!(clear_leftovers(&root, &|pid| pid == running));
        assert_eq!(names(&root), ["incoming-7.app", "previous-7.app"]);
        assert!(whole(&root.join("incoming-7.app")) && whole(&root.join("previous-7.app")));
        assert!(!clear_leftovers(&root, &|pid| pid == running), "nothing more to take");
        assert!(clear_leftovers(&root, &|_| false));
        assert!(!root.exists());
        assert!(!clear_leftovers(&root, &|_| false));
    }

    /// #917: a removal never deletes a shared path where it is: moved out first, so even one
    /// that fails halfway leaves nothing half deleted at that path.
    #[test]
    fn a_removal_that_fails_halfway_leaves_nothing_at_the_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(UPDATE_DIR_NAME);
        let incoming = root.join("incoming.app");
        bundle(&incoming);
        // A folder whose entries cannot be removed (by anyone but root).
        let stuck = incoming.join("Contents/Resources");
        fs::create_dir_all(&stuck).unwrap();
        fs::write(stuck.join("icon"), "i").unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        let _ = discard(&incoming);
        let left = names(&root);
        // Writable again, wherever it is now, so the temp folder can go.
        let moved = left.iter().map(|n| root.join(n).join("Contents/Resources"));
        for stuck in moved.chain([stuck.clone()]) {
            let _ = fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700));
        }
        assert!(!incoming.exists(), "half deleted where it was: {left:?}");
        assert!(left.iter().all(|n| n.starts_with("gone-")), "{left:?}");
    }

    /// #917: two runs of the bundle stage the same release at once: `incoming.app` only ever
    /// holds a whole, checked copy, never one still being copied.
    #[test]
    fn two_runs_staging_at_once_only_ever_put_a_whole_copy_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = staging_paths(&dir.path().join("Applications/Manifold.app"));
        let verify = |at: &Path| if whole(at) { Ok(()) } else { Err("not whole".to_owned()) };
        let in_place = || {
            let at = &paths.incoming;
            assert!(!at.exists() || whole(at), "a copy in progress at incoming.app");
        };
        let staged = stage(
            &paths,
            "0.61.0",
            1,
            |to| {
                fs::create_dir_all(to.join("Contents/MacOS")).unwrap();
                fs::write(to.join("Contents/Info.plist"), "plist").unwrap();
                in_place();
                // Another run stages it meanwhile, all the way.
                let other = |to: &Path| {
                    bundle(to);
                    in_place();
                    Ok(())
                };
                assert_eq!(stage(&paths, "0.61.0", 2, other, verify), Ok(()));
                in_place();
                fs::write(to.join("Contents/MacOS/Manifold"), "exe").unwrap();
                Ok(())
            },
            verify,
        );
        assert_eq!(staged, Ok(()));
        assert!(whole(&paths.incoming));
        assert_eq!(names(&paths.root), ["incoming.app", STAGED_MARKER]);
        assert_eq!(fs::read_to_string(paths.root.join(STAGED_MARKER)).unwrap(), "0.61.0");
    }

    /// #917: alone, a run stages as before: the checked copy at `incoming.app` and its marker. One
    /// that does not check out stays out, and so does its copy.
    #[test]
    fn a_run_alone_stages_a_checked_copy_and_its_marker() {
        let dir = tempfile::tempdir().unwrap();
        let paths = staging_paths(&dir.path().join("Applications/Manifold.app"));
        let verify = |at: &Path| if whole(at) { Ok(()) } else { Err("not whole".to_owned()) };
        let full = |to: &Path| {
            bundle(to);
            Ok(())
        };
        assert_eq!(stage(&paths, "0.61.0", 1, full, verify), Ok(()));
        assert_eq!(names(&paths.root), ["incoming.app", STAGED_MARKER]);
        // A later release over it: the old copy goes as a whole, the new one takes its place.
        fs::write(paths.incoming.join("old"), "").unwrap();
        assert_eq!(stage(&paths, "0.62.0", 1, full, verify), Ok(()));
        assert!(!paths.incoming.join("old").exists());
        assert_eq!(fs::read_to_string(paths.root.join(STAGED_MARKER)).unwrap(), "0.62.0");
        let half = |to: &Path| {
            fs::create_dir_all(to.join("Contents")).unwrap();
            fs::write(to.join("Contents/Info.plist"), "plist").unwrap();
            Ok(())
        };
        assert!(stage(&paths, "0.63.0", 1, half, verify).is_err());
        // The earlier copy is no longer marked as whole, and the failed one is gone.
        assert_eq!(names(&paths.root), ["incoming.app"]);
    }

    #[test]
    fn a_name_in_the_staging_folder_says_whose_it_is() {
        assert_eq!(owner("incoming-42.app"), Some(42));
        assert_eq!(owner("previous-42.app"), Some(42));
        assert_eq!(owner("gone-42-3"), Some(42));
        for shared in ["incoming.app", "previous.app", STAGED_MARKER, "incoming-x.app", "gone-"] {
            assert_eq!(owner(shared), None, "{shared}");
        }
    }

    #[test]
    fn a_staged_bundle_must_be_the_signed_release_of_this_app() {
        let info = |v: &str, id: &str| BundleInfo { version: v.into(), bundle_id: id.into() };
        let expected = info("0.61.0", "com.manifold.app");
        let verdict =
            |found: Option<BundleInfo>| staged_bundle_verdict(found.as_ref(), &expected, "0.60.1");
        assert_eq!(verdict(Some(info("0.61.0", "com.manifold.app"))), Ok(()));
        assert_eq!(verdict(None), Err(BundleRefusal::Unreadable));
        assert_eq!(verdict(Some(info("0.61.1", "com.manifold.app"))), Err(BundleRefusal::Version));
        assert_eq!(verdict(Some(info("0.61.0", "com.other.app"))), Err(BundleRefusal::BundleId));
        // #1125: the new name's id is taken too, and no other.
        assert_eq!(verdict(Some(info("0.61.0", SUCCESSOR_BUNDLE_ID))), Ok(()));
        assert_eq!(
            verdict(Some(info("0.61.0", "dev.trunkr.app.evil"))),
            Err(BundleRefusal::BundleId)
        );
        assert_eq!(verdict(Some(info("0.61.0", ""))), Err(BundleRefusal::BundleId));
        // Not newer than what runs.
        let same = staged_bundle_verdict(Some(&expected), &expected, "0.61.0");
        assert_eq!(same, Err(BundleRefusal::Version));
        let no_id = info("0.61.0", "");
        assert_eq!(
            staged_bundle_verdict(Some(&no_id), &no_id, "0.60.1"),
            Err(BundleRefusal::BundleId)
        );
    }

    /// Two runs of one bundle (other data folders) stage into one folder: only a copy its stager
    /// marked as whole is swapped in or taken over, never one still being copied (#414).
    #[test]
    fn only_a_finished_copy_is_swapped_in_or_taken_over() {
        let expected =
            BundleInfo { version: "0.61.0".into(), bundle_id: "com.manifold.app".into() };
        let verdict = |marker: Option<&str>, found: Option<&BundleInfo>| {
            finished_copy_verdict(marker, found, &expected, "0.60.1")
        };
        assert_eq!(verdict(Some("0.61.0\n"), Some(&expected)), Ok(()));
        // Its Info.plist is there, the rest maybe not yet.
        assert_eq!(verdict(None, Some(&expected)), Err(BundleRefusal::Unfinished));
        assert_eq!(verdict(Some("0.60.9"), Some(&expected)), Err(BundleRefusal::Unfinished));
        // The marker never stands in for the bundle's own check.
        assert_eq!(verdict(Some("0.61.0"), None), Err(BundleRefusal::Unreadable));
        let other = BundleInfo { bundle_id: "com.other.app".into(), ..expected.clone() };
        assert_eq!(verdict(Some("0.61.0"), Some(&other)), Err(BundleRefusal::BundleId));
    }

    #[test]
    fn the_swap_command_refuses_paths_of_another_bundle() {
        let target = p("/Applications/Manifold.app");
        let paths = staging_paths(&target);
        let log = p("/tmp/swap.log");
        let open = p("/usr/bin/open");
        let (program, args) =
            swap_command(42, &target, &target, &paths, true, &log, 300, &open).unwrap();
        assert_eq!(program, p("/bin/sh"));
        assert_eq!(args[0], "-c");
        assert_eq!(args[1], SWAP_SCRIPT);
        assert_eq!(
            &args[3..],
            [
                "42",
                "/Applications/Manifold.app",
                "/Applications/.manifold-update/incoming.app",
                "/Applications/.manifold-update",
                "1",
                "/tmp/swap.log",
                "300",
                "/usr/bin/open",
                "/Applications/Manifold.app",
            ]
        );
        let other = staging_paths(&p("/Users/u/Applications/Manifold.app"));
        assert_eq!(swap_command(42, &target, &target, &other, true, &log, 300, &open), None);
        assert_eq!(swap_command(0, &target, &target, &paths, true, &log, 300, &open), None);
        let not_a_bundle = p("/Applications/Manifold");
        let not_paths = staging_paths(&not_a_bundle);
        assert_eq!(
            swap_command(42, &not_a_bundle, &not_a_bundle, &not_paths, true, &log, 300, &open),
            None
        );
        // #1125: the new bundle goes in as `Trunkr.app` beside it, and nowhere else.
        let trunkr = p("/Applications/Trunkr.app");
        let (_, args) = swap_command(42, &target, &trunkr, &paths, true, &log, 300, &open).unwrap();
        assert_eq!(args.last().map(String::as_str), Some("/Applications/Trunkr.app"));
        let elsewhere = [
            "/Applications/Other.app",
            "/Users/u/Applications/Trunkr.app",
            "/tmp/x",
            "/Applications/Trunkr.app/",
            "/Applications/./Trunkr.app",
            "/Applications/Manifold.app/",
        ];
        for elsewhere in elsewhere {
            let dest = p(elsewhere);
            assert_eq!(swap_command(42, &target, &dest, &paths, true, &log, 300, &open), None);
        }
    }

    /// #1125: the bridge to the new name. A bundle of the new id goes in as `Trunkr.app` beside
    /// the running one; the running app's own id keeps its place, whatever the folder is named.
    #[test]
    fn the_new_names_bundle_goes_in_as_trunkr_app() {
        let manifold = p("/Applications/Manifold.app");
        let trunkr = p("/Applications/Trunkr.app");
        let own = "com.manifold.app";
        assert_eq!(swap_destination(&manifold, own, SUCCESSOR_BUNDLE_ID), trunkr);
        assert_eq!(swap_destination(&manifold, own, own), manifold);
        // Once renamed, an update keeps the place the user gave it.
        let renamed = p("/Users/u/Applications/My Trunkr.app");
        assert_eq!(swap_destination(&renamed, SUCCESSOR_BUNDLE_ID, SUCCESSOR_BUNDLE_ID), renamed);
        assert_eq!(swap_destination(&trunkr, own, SUCCESSOR_BUNDLE_ID), trunkr);
    }

    /// #1125: the dmg of the rename release holds `Trunkr.app`, every older one `Manifold.app`;
    /// a link or a file of that name is no bundle.
    #[test]
    fn the_dmgs_bundle_is_trunkr_app_or_manifold_app() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path();
        assert_eq!(bundle_in_dmg(mount), None);
        fs::write(mount.join("Trunkr.app"), "").unwrap();
        assert_eq!(bundle_in_dmg(mount), None);
        fs::create_dir(mount.join("Manifold.app")).unwrap();
        assert_eq!(bundle_in_dmg(mount), Some(mount.join("Manifold.app")));
        fs::remove_file(mount.join("Trunkr.app")).unwrap();
        fs::create_dir(mount.join("Trunkr.app")).unwrap();
        assert_eq!(bundle_in_dmg(mount), Some(mount.join("Trunkr.app")));
        let linked = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(mount.join("Trunkr.app"), linked.path().join("Trunkr.app"))
            .unwrap();
        assert_eq!(bundle_in_dmg(linked.path()), None);
    }

    /// The real script, on a folder of its own, with a fake opener that records what it opened.
    mod script {
        use super::*;
        use std::fs;
        use std::process::Command;

        struct Run {
            dir: tempfile::TempDir,
            target: PathBuf,
            paths: StagingPaths,
            opened: PathBuf,
        }

        fn setup(incoming: bool) -> Run {
            let dir = tempfile::tempdir().unwrap();
            let apps = dir.path().join("Applications");
            let target = apps.join("Manifold.app");
            fs::create_dir_all(target.join("Contents")).unwrap();
            fs::write(target.join("Contents/version"), "old").unwrap();
            let paths = staging_paths(&target);
            if incoming {
                fs::create_dir_all(paths.incoming.join("Contents")).unwrap();
                fs::write(paths.incoming.join("Contents/version"), "new").unwrap();
            }
            let opened = dir.path().join("opened");
            Run { dir, target, paths, opened }
        }

        /// Runs the helper for a process that has already ended, and waits for it.
        fn swap(r: &Run, relaunch: bool) -> bool {
            swap_logged(r, relaunch, &r.dir.path().join("swap.log"))
        }

        fn swap_logged(r: &Run, relaunch: bool, log: &Path) -> bool {
            swap_to(r, &r.target, relaunch, log)
        }

        /// `Trunkr.app` beside the target (#1125).
        fn trunkr(r: &Run) -> PathBuf {
            r.target.with_file_name(SUCCESSOR_BUNDLE_NAME)
        }

        fn swap_to(r: &Run, dest: &Path, relaunch: bool, log: &Path) -> bool {
            let opener = r.dir.path().join("open.sh");
            fs::write(&opener, format!("#!/bin/sh\necho \"$1\" >> '{}'\n", r.opened.display()))
                .unwrap();
            Command::new("/bin/chmod").arg("+x").arg(&opener).status().unwrap();
            let mut gone = Command::new("/bin/sh").arg("-c").arg("exit 0").spawn().unwrap();
            let pid = gone.id();
            gone.wait().unwrap();
            let (program, args) =
                swap_command(pid, &r.target, dest, &r.paths, relaunch, log, 5, &opener).unwrap();
            Command::new(program).args(args).status().unwrap().success()
        }

        fn version(r: &Run) -> String {
            fs::read_to_string(r.target.join("Contents/version")).unwrap()
        }

        #[test]
        fn the_new_bundle_goes_in_and_the_staging_folder_goes() {
            let r = setup(true);
            assert!(swap(&r, true));
            assert_eq!(version(&r), "new");
            assert!(!r.paths.root.exists());
            assert_eq!(fs::read_to_string(&r.opened).unwrap().trim(), r.target.to_str().unwrap());
        }

        /// #917: the swap's cleanup takes only its own old bundle and the marker: another run's
        /// copy in progress in the folder stays whole, and so does the folder.
        #[test]
        fn a_swap_leaves_another_runs_staging_alone() {
            let r = setup(true);
            let other = r.paths.root.join("incoming-7.app");
            bundle(&other);
            fs::write(r.paths.root.join(STAGED_MARKER), "0.61.0").unwrap();
            assert!(swap(&r, false));
            assert_eq!(version(&r), "new");
            assert!(whole(&other));
            assert_eq!(names(&r.paths.root), ["incoming-7.app"]);
        }

        #[test]
        fn the_script_removes_the_marker_by_its_name() {
            assert!(SWAP_SCRIPT.contains(&format!("\"$root/{STAGED_MARKER}\"")));
        }

        #[test]
        fn without_a_staged_bundle_the_old_one_stays_and_reopens() {
            let r = setup(false);
            assert!(!swap(&r, true));
            assert_eq!(version(&r), "old");
            assert!(r.opened.exists());
        }

        #[test]
        fn a_log_that_cannot_be_written_still_swaps_and_reopens() {
            let r = setup(true);
            assert!(swap_logged(&r, true, &r.dir.path().join("no-such-folder/swap.log")));
            assert_eq!(version(&r), "new");
            assert!(r.opened.exists());
        }

        /// #1125: the first bundle of the new name goes in as `Trunkr.app`, the old
        /// `Manifold.app` goes, and the relaunch opens Trunkr.
        #[test]
        fn the_new_name_replaces_manifold_app_under_its_own_name() {
            let r = setup(true);
            let dest = trunkr(&r);
            assert!(swap_to(&r, &dest, true, &r.dir.path().join("swap.log")));
            assert_eq!(fs::read_to_string(dest.join("Contents/version")).unwrap(), "new");
            assert!(!r.target.exists(), "no Manifold.app is left");
            assert!(!r.paths.root.exists());
            assert_eq!(fs::read_to_string(&r.opened).unwrap().trim(), dest.to_str().unwrap());
        }

        /// The new bundle goes in before the old one goes: a folder whose old bundle cannot be
        /// moved aside still has the new one, so a swap that stops halfway leaves an app there.
        #[test]
        fn the_new_name_goes_in_before_the_old_app_goes() {
            let r = setup(true);
            let dest = trunkr(&r);
            fs::remove_dir_all(&r.target).unwrap();
            assert!(swap_to(&r, &dest, true, &r.dir.path().join("swap.log")));
            assert_eq!(fs::read_to_string(dest.join("Contents/version")).unwrap(), "new");
            assert_eq!(fs::read_to_string(&r.opened).unwrap().trim(), dest.to_str().unwrap());
        }

        /// A `Trunkr.app` already there is never replaced nor moved into: nothing changes, and
        /// the old app reopens.
        #[test]
        fn a_trunkr_app_already_there_is_left_alone() {
            let r = setup(true);
            let dest = trunkr(&r);
            fs::create_dir_all(dest.join("Contents")).unwrap();
            fs::write(dest.join("Contents/version"), "theirs").unwrap();
            assert!(!swap_to(&r, &dest, true, &r.dir.path().join("swap.log")));
            assert_eq!(fs::read_to_string(dest.join("Contents/version")).unwrap(), "theirs");
            assert_eq!(names(&dest), ["Contents"]);
            assert_eq!(version(&r), "old");
            let staged = fs::read_to_string(r.paths.incoming.join("Contents/version"));
            assert_eq!(staged.unwrap(), "new");
            assert_eq!(fs::read_to_string(&r.opened).unwrap().trim(), r.target.to_str().unwrap());
        }

        /// A link at `Trunkr.app`, even one to nothing, is never replaced either.
        #[test]
        fn a_link_at_trunkr_app_is_left_alone() {
            let r = setup(true);
            let dest = trunkr(&r);
            std::os::unix::fs::symlink(r.dir.path().join("nothing"), &dest).unwrap();
            assert!(!swap_to(&r, &dest, true, &r.dir.path().join("swap.log")));
            assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_symlink());
            assert!(!r.dir.path().join("nothing").exists());
            assert_eq!(version(&r), "old");
            let staged = fs::read_to_string(r.paths.incoming.join("Contents/version"));
            assert_eq!(staged.unwrap(), "new");
            assert_eq!(fs::read_to_string(&r.opened).unwrap().trim(), r.target.to_str().unwrap());
        }

        #[test]
        fn an_ordinary_quit_swaps_without_reopening() {
            let r = setup(true);
            assert!(swap(&r, false));
            assert_eq!(version(&r), "new");
            assert!(!r.opened.exists());
        }
    }
}
