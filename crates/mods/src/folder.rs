//! A mod's folder (#941): every file in it is its code, read whole (at most 64 files and 1 MB, no
//! links, UTF-8 text), and the SHA-256 over all of them is what a yes is bound to.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

/// More files than this refuses the mod.
pub const MAX_FILES: usize = 64;
/// More bytes than this, all files together, refuses the mod.
pub const MAX_BYTES: u64 = 1 << 20;
/// Folders deeper than this refuse the mod.
const MAX_DEPTH: usize = 8;

/// A mod's id, its folder's name: lowercase letters, digits and `-`, at most 40.
pub fn is_id(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A mod's files: `/` paths inside its folder, each file's text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModFiles {
    pub files: BTreeMap<String, String>,
}

/// Reads every file of the mod in `dir`.
pub fn read_mod(dir: &Path) -> Result<ModFiles, String> {
    let mut out = ModFiles::default();
    let mut bytes = 0u64;
    walk(dir, "", 0, &mut out, &mut bytes)?;
    Ok(out)
}

fn walk(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut ModFiles,
    bytes: &mut u64,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("{prefix} is nested too deep"));
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("the mod's folder: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("the mod's folder: {e}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| format!("{rel}: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{rel} is a link, which a mod's folder may not hold"));
        }
        if meta.is_dir() {
            walk(&entry.path(), &rel, depth + 1, out, bytes)?;
            continue;
        }
        // Not a pipe or a device: reading one could wait forever.
        if !meta.is_file() {
            return Err(format!("{rel} is not a file"));
        }
        if out.files.len() == MAX_FILES {
            return Err("the mod's folder holds more than 64 files".into());
        }
        // Read through the room left, so a file that grows meanwhile is not read whole.
        let mut raw = Vec::new();
        let file = std::fs::File::open(entry.path()).map_err(|e| format!("{rel}: {e}"))?;
        let room = MAX_BYTES.saturating_sub(*bytes) + 1;
        file.take(room).read_to_end(&mut raw).map_err(|e| format!("{rel}: {e}"))?;
        *bytes += raw.len() as u64;
        if *bytes > MAX_BYTES {
            return Err("the mod's folder holds more than 1 MB".into());
        }
        let text = String::from_utf8(raw).map_err(|_| format!("{rel} is not UTF-8 text"))?;
        out.files.insert(rel, text);
    }
    Ok(())
}

/// The SHA-256 over every file, in path order: its path, a 0 byte, its length and its bytes.
pub fn hash(files: &ModFiles) -> String {
    let mut sha = Sha256::new();
    for (path, text) in &files.files {
        sha.update(path.as_bytes());
        sha.update([0]);
        sha.update((text.len() as u64).to_le_bytes());
        sha.update(text.as_bytes());
    }
    sha.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn an_id_is_lowercase_letters_digits_and_dashes() {
        assert!(is_id("ci-status") && is_id("a") && is_id(&"x".repeat(40)));
        for bad in ["", "CI", "ci_status", "ci status", "../x", &"x".repeat(41)] {
            assert!(!is_id(bad), "{bad}");
        }
    }

    #[test]
    fn every_file_is_read_with_slash_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[("mod.json", "{}"), ("main.js", "1"), ("lib/a.js", "2")]);
        let files = read_mod(dir.path()).unwrap();
        let paths: Vec<&str> = files.files.keys().map(String::as_str).collect();
        assert_eq!(paths, ["lib/a.js", "main.js", "mod.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_folder_refuses_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[("main.js", "1")]);
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("hosts.js")).unwrap();
        assert_eq!(
            read_mod(dir.path()).unwrap_err(),
            "hosts.js is a link, which a mod's folder may not hold"
        );
    }

    #[test]
    fn more_than_64_files_or_1_mb_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..=MAX_FILES {
            write(dir.path(), &[(&format!("f{i}.js"), "1")]);
        }
        assert!(read_mod(dir.path()).unwrap_err().contains("more than 64 files"));
        let dir = tempfile::tempdir().unwrap();
        let big = "x".repeat((MAX_BYTES / 2 + 1) as usize);
        write(dir.path(), &[("a.js", &big), ("b.js", &big)]);
        assert!(read_mod(dir.path()).unwrap_err().contains("more than 1 MB"));
    }

    #[test]
    fn the_hash_changes_with_any_file_and_its_name() {
        let files = |list: &[(&str, &str)]| ModFiles {
            files: list.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect(),
        };
        let base = hash(&files(&[("main.js", "a"), ("mod.json", "{}")]));
        assert_eq!(base.len(), 64);
        assert_ne!(base, hash(&files(&[("main.js", "b"), ("mod.json", "{}")])));
        assert_ne!(base, hash(&files(&[("start.js", "a"), ("mod.json", "{}")])));
        assert_ne!(base, hash(&files(&[("main.js", "a"), ("mod.json", "{}"), ("x", "")])));
        // A byte moved from one file's end to the next file's name is another code.
        assert_ne!(
            hash(&files(&[("a", "bc"), ("d", "")])),
            hash(&files(&[("a", "b"), ("cd", "")]))
        );
    }

    #[test]
    fn the_hash_does_not_depend_on_read_order() {
        let mut a = ModFiles::default();
        a.files.insert("b.js".into(), "2".into());
        a.files.insert("a.js".into(), "1".into());
        let mut b = ModFiles::default();
        b.files.insert("a.js".into(), "1".into());
        b.files.insert("b.js".into(), "2".into());
        assert_eq!(hash(&a), hash(&b));
    }

    /// A pipe would make the reader wait forever.
    #[cfg(unix)]
    #[test]
    fn a_pipe_in_the_folder_refuses_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[("main.js", "1")]);
        let made = std::process::Command::new("mkfifo").arg(dir.path().join("pipe.js")).status();
        assert!(made.unwrap().success());
        assert_eq!(read_mod(dir.path()).unwrap_err(), "pipe.js is not a file");
    }
}
