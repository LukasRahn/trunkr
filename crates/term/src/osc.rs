//! The OSCs the terminal answers itself rather than alacritty: OSC 52 (a program writing to the
//! clipboard) and OSC 7 (a shell reporting its folder), taken with Electron's rules
//! (`manifold_core::osc`) instead of alacritty's. `manifold_pulse::scan` finds them in the pane's
//! raw output, with the Pulse lines.

use std::path::{Path, PathBuf};

use manifold_core::osc::{is_local_osc7_host, osc7_path_plausible, parse_osc7_cwd};

/// The folder an OSC 7 report names, if it can be a local one (Electron's `ptyReportCwd`): a
/// well-formed `file://` URL, a host that is this machine (or none), a plausible absolute path
/// that is no UNC or device path, made absolute as Node's `path.resolve` does. Whether it is a
/// directory is the caller's to ask, off the pty's reader: a hung mount would stop the output.
pub fn resolve_osc7(raw: &str, hostname: &str) -> Option<PathBuf> {
    let parsed = parse_osc7_cwd(raw)?;
    if !is_local_osc7_host(&parsed.host, hostname) || !osc7_path_plausible(&parsed.path) {
        return None;
    }
    std::path::absolute(Path::new(&parsed.path)).ok()
}

/// This machine's name, as Node's `os.hostname()` gives it.
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::resolve_osc7;

    #[test]
    fn a_report_names_a_folder_only_if_it_can_be_a_local_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().replace('\\', "/");
        let url = |host: &str| {
            let sep = if path.starts_with('/') { "" } else { "/" };
            format!("file://{host}{sep}{path}")
        };
        let real = std::path::absolute(dir.path()).unwrap();
        assert_eq!(resolve_osc7(&url(""), "box"), Some(real.clone()));
        assert_eq!(resolve_osc7(&url("BOX"), "box"), Some(real.clone()));
        assert_eq!(resolve_osc7(&url("localhost"), "box"), Some(real));
        // Another host (a shell over SSH), a UNC path.
        assert_eq!(resolve_osc7(&url("elsewhere"), "box"), None);
        assert_eq!(resolve_osc7("file:////server/share", "box"), None);
        // An automounter's folder (#506): the pane would stat it and so reach the host it names.
        assert_eq!(resolve_osc7("file:///net/evil.example/x", "box"), None);
        // The disk is not asked here: a folder that is not there passes.
        let gone = resolve_osc7(&format!("{}/nope", url("")), "box");
        assert_eq!(gone, Some(std::path::absolute(dir.path().join("nope")).unwrap()));
    }
}
