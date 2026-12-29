//! Against OpenSSH's own `sftp-server`, spoken to over its pipes as ssh would carry them: the
//! protocol, the remote side and the local side on the same operations. Windows ships the server
//! with its OpenSSH; elsewhere the test passes with a note when none is installed.

use std::path::{Path, PathBuf};
use trunkr_core::names;

use trunkr_core::sftp::Kind;
use trunkr_sftp::connect::start;
use trunkr_sftp::{ErrorKind, Files, Fs, LocalFs, RemoteFs};

fn server() -> Option<PathBuf> {
    let candidates = [
        r"C:\Windows\System32\OpenSSH\sftp-server.exe",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/sftp-server",
    ];
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

/// `dir` as the server names it: `/C:/x/y` on Windows.
fn remote_path(dir: &Path) -> String {
    let p = dir.to_string_lossy().replace('\\', "/");
    if cfg!(windows) { format!("/{p}") } else { p }
}

fn remote() -> Option<RemoteFs> {
    let Some(path) = server() else {
        eprintln!("no sftp-server on this machine: skipped");
        return None;
    };
    Some(RemoteFs::new(start(&path, &[], &[]).expect("the server speaks SFTP")))
}

/// #764: a pasted image lands on the host through SFTP as `paste::upload` writes it, twice into
/// the same folders, never over a name that is taken, owner-only on a POSIX host.
#[test]
fn a_pasted_image_lands_on_the_host_through_sftp() {
    use trunkr_sftp::paste::{host_path, upload};
    let Some(server) = server() else {
        eprintln!("no sftp-server on this machine: skipped");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = remote_path(tmp.path());
    let fs = RemoteFs::with_home(start(&server, &[], &[]).expect("the server speaks SFTP"), &home);
    let (one, two) = ("paste-0123456789abcdef.png", "paste-fedcba9876543210.png");
    assert_eq!(upload(&fs, &home, one, b"png one").unwrap(), host_path(&fs, &home, one));
    assert_eq!(upload(&fs, &home, two, b"png two").unwrap(), host_path(&fs, &home, two));
    // SFTP v3 has no status for a taken name: some failure, and the image there stays.
    assert!(upload(&fs, &home, one, b"over").is_err());
    let dir = tmp.path().join(names::HOST_DIR).join("pasted-images");
    assert_eq!(std::fs::read(dir.join(one)).unwrap(), b"png one");
    assert_eq!(std::fs::read(dir.join(two)).unwrap(), b"png two");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join(one))), (0o700, 0o600));
    }
}

/// The same operations on both sides, from `root` (in each side's own spelling).
fn exercise(fs: &dyn Fs, root: &str) {
    let a = fs.join(root, "a");
    fs.mkdir(&a).unwrap();
    assert_eq!(fs.mkdir(&a).unwrap_err().kind, ErrorKind::Exists);
    let f = fs.join(&a, "f.txt");
    let st = fs.write_file_stat(&f, b"hello").unwrap();
    assert_eq!((st.kind, st.size), (Kind::File, 5));
    assert_eq!(fs.create_file(&f).unwrap_err().kind, ErrorKind::Exists);
    // A part file opens only where nothing is: the file there keeps its bytes.
    assert!(fs.create_new(&f, None).is_err());
    let mut read = fs.open_read(&f).unwrap();
    assert_eq!(read.next_chunk().unwrap().as_deref(), Some(&b"hello"[..]));
    drop(read);
    let g = fs.join(&a, "g.txt");
    fs.create_file(&g).unwrap();
    // A plain rename never goes over a name that is taken; the replacing one does.
    assert_eq!(fs.rename(&g, &f).unwrap_err().kind, ErrorKind::Exists);
    fs.write_file_stat(&g, b"replaced").unwrap();
    fs.rename_replacing(&g, &f).unwrap();
    assert!(fs.lstat(&g).unwrap().is_none());
    let mut read = fs.open_read(&f).unwrap();
    assert_eq!(read.next_chunk().unwrap().as_deref(), Some(&b"replaced"[..]));
    assert_eq!(read.next_chunk().unwrap(), None);
    drop(read);
    // A replacing rename never goes over a folder.
    let sub = fs.join(&a, "sub");
    fs.mkdir(&sub).unwrap();
    let h = fs.join(&a, "h.txt");
    fs.create_file(&h).unwrap();
    assert_eq!(fs.rename_replacing(&h, &sub).unwrap_err().kind, ErrorKind::Exists);
    let listing = fs.list(&a, 100).unwrap();
    let mut names: Vec<_> = listing.entries.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    names.sort_by_key(|(name, _)| *name);
    assert_eq!(names, [("f.txt", Kind::File), ("h.txt", Kind::File), ("sub", Kind::Dir)]);
    assert_eq!(listing.invalid, 0);
    assert!(!listing.truncated);
    let capped = fs.list(&a, 2).unwrap();
    assert!(capped.truncated && capped.entries.len() == 2);
    assert_eq!(fs.rmdir(&a).unwrap_err().kind, ErrorKind::NotEmpty);
    for name in ["f.txt", "h.txt"] {
        fs.unlink(&fs.join(&a, name)).unwrap();
    }
    fs.rmdir(&sub).unwrap();
    fs.rmdir(&a).unwrap();
    assert!(fs.lstat(&a).unwrap().is_none());
    assert_eq!(fs.list(&a, 10).unwrap_err().kind, ErrorKind::NotFound);
}

#[test]
fn both_sides_do_the_same() {
    let dir = tempfile::tempdir().unwrap();
    exercise(&LocalFs::default(), &dir.path().to_string_lossy());
    let Some(fs) = remote() else { return };
    let dir = tempfile::tempdir().unwrap();
    exercise(&fs, &remote_path(dir.path()));
}

/// Gives the folder at `path`, or the link itself there, the time `secs`.
#[cfg(windows)]
fn set_time(path: &Path, secs: u64) {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_BACKUP_SEMANTICS and FILE_FLAG_OPEN_REPARSE_POINT.
    let mut open = std::fs::OpenOptions::new();
    let folder = open.write(true).custom_flags(0x0220_0000).open(path).unwrap();
    folder.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
}

/// A junction in a folder of a Windows host is a link: a listing says so, and a delete takes the
/// junction and leaves what it points at. The folders beside it are folders.
#[cfg(windows)]
#[test]
fn a_junction_on_a_windows_host_is_a_link() {
    use trunkr_core::sftp::LinkTo;
    let Some(server) = server() else {
        eprintln!("no sftp-server on this machine: skipped");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let (folder, outside) = (tmp.path().join("node_modules"), tmp.path().join("packages"));
    std::fs::create_dir_all(folder.join("own").join("deep")).unwrap();
    std::fs::write(folder.join("own").join("deep").join("a.txt"), "a").unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "precious").unwrap();
    let junction = |at: &Path, to: &Path| {
        let mut make = std::process::Command::new("cmd");
        let made = make.args(["/C", "mklink", "/J"]).arg(at).arg(to).output().unwrap();
        assert!(made.status.success());
    };
    junction(&folder.join("shared"), &outside);
    junction(&folder.join("own").join("gone"), &tmp.path().join("nowhere"));
    junction(&tmp.path().join("alone"), &outside);
    set_time(&outside, 1_700_000_000);
    let session = start(&server, &[], &[]).expect("the server speaks SFTP");
    let fs = RemoteFs::with_home(session, &remote_path(tmp.path()));
    let at = |path: &Path| remote_path(path);
    let mut entries = fs.list(&at(&folder), 100).unwrap().entries;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let kinds: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.kind, e.link_to)).collect();
    let link = ("shared", Kind::Link, Some(LinkTo::Dir));
    assert_eq!(kinds, [("own", Kind::Dir, None), link]);
    let kind = |path: &Path| fs.lstat(&at(path)).unwrap().map(|st| st.kind);
    assert_eq!(kind(&folder.join("shared")), Some(Kind::Link));
    assert_eq!((kind(&folder), kind(&outside)), (Some(Kind::Dir), Some(Kind::Dir)));
    let own = fs.list(&at(&folder.join("own")), 100).unwrap().entries;
    let gone = own.iter().find(|e| e.name == "gone").map(|e| (e.kind, e.link_to));
    assert_eq!(gone, Some((Kind::Link, Some(LinkTo::Broken))));
    trunkr_sftp::fs::remove_tree(&fs, &at(&folder), &|| false).unwrap();
    assert!(!folder.exists());
    // One of the same time as what it leads to is told from no folder, and goes alone all the same.
    let alone = tmp.path().join("alone");
    set_time(&alone, 1_700_000_000);
    assert_eq!(kind(&alone), Some(Kind::Dir));
    trunkr_sftp::fs::remove_tree(&fs, &at(&alone), &|| false).unwrap();
    assert!(!alone.exists());
    assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "precious");
    // What is no link does not go this way.
    assert!(fs.unlink(&at(&outside)).is_err() && outside.exists());
}

/// What the tab Files does in a folder, and what came of each step.
fn work_in(files: &Files) -> Vec<String> {
    use trunkr_core::file_stamp::{FileStamp, SaveExpect};
    use trunkr_core::text_eol::Eol;
    let mut said = Vec::new();
    let mut say = |what: &str, came: String| said.push(format!("{what}: {came}"));
    let list = |rel: &str| {
        let list = files.list(rel)?;
        let name = |e: trunkr_core::workspace_files::FileEntry| {
            if e.dir { format!("{}/", e.name) } else { e.name }
        };
        Some(list.entries.into_iter().map(name).collect::<Vec<_>>())
    };
    let new = SaveExpect::Stamp(FileStamp::Absent);
    say("nothing yet", format!("{:?}", list("")));
    say("deep file", format!("{:?}", files.create_file("src/lib/b.txt")));
    say("again", format!("{:?}", files.create_file("src/lib/b.txt")));
    say("folder over it", format!("{:?}", files.create_folder("src/lib/b.txt")));
    say("folder", format!("{:?}", files.create_folder("src/Zed")));
    say("under a file", format!("{}", files.create_file("src/lib/b.txt/c").is_err()));
    say("save new", format!("{}", files.write("src/a.txt", "a\nb\n", Eol::Crlf, new).is_ok()));
    let read = files.read("src/a.txt").unwrap();
    say("read", format!("{:?} {:?}", read.content, read.eol));
    say("same", format!("{}", files.stamp("src/a.txt") == Some(read.stamp)));
    say("save as new", format!("{:?}", files.write("src/a.txt", "x", Eol::Lf, new).err()));
    let over = SaveExpect::Stamp(read.stamp);
    let wrote = files.write("src/a.txt", "a, longer\n", Eol::Lf, over).unwrap();
    say("moved on", format!("{}", files.stamp("src/a.txt") == Some(wrote) && wrote != read.stamp));
    say("too late", format!("{:?}", files.write("src/a.txt", "x", Eol::Lf, over).err()));
    say("no folder", format!("{}", files.write("no/a.txt", "x", Eol::Lf, new).is_err()));
    say("list", format!("{:?} {:?} {:?}", list(""), list("src"), list("src/lib")));
    say("no list", format!("{:?} {:?}", list("src/a.txt"), list("gone")));
    say("read none", format!("{:?} {:?}", files.read("gone"), files.read("src")));
    say("move over", format!("{:?}", files.rename("src/a.txt", "src/lib/b.txt")));
    say("move none", format!("{:?}", files.rename("gone", "src/x")));
    say("move", format!("{:?}", files.rename("src/a.txt", "docs/new/a.txt")));
    say("move into itself", format!("{}", files.rename("docs", "docs/new/docs").is_err()));
    say("delete", format!("{:?} {:?}", files.delete("src"), files.delete("src")));
    say("left", format!("{:?} {:?}", list(""), list("docs/new")));
    said
}

#[test]
fn the_files_of_a_folder_do_the_same_on_a_server_as_here() {
    let here = tempfile::tempdir().unwrap();
    let expected = work_in(&Files::Here(here.path().to_owned()));
    assert!(expected.iter().any(|line| line == "left: Some([\"docs/\"]) Some([\"a.txt\"])"));
    let Some(fs) = remote() else { return };
    let there = tempfile::tempdir().unwrap();
    let session = fs.session().clone();
    let root = remote_path(there.path());
    let files = Files::There { fs: std::sync::Arc::new(fs), root };
    assert_eq!(work_in(&files), expected);
    assert!(!files.closed());
    session.disconnect();
    assert_eq!(files.list(""), None);
    // The thread that reads the server's answers sees its end.
    for _ in 0..500 {
        if files.closed() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the end of the connection is not known");
}

#[test]
fn a_large_file_crosses_in_order_and_a_large_folder_lists_whole() {
    let Some(fs) = remote() else { return };
    let dir = tempfile::tempdir().unwrap();
    let root = remote_path(dir.path());
    // Pipelined both ways: 33 chunks in flight out of order would scramble it.
    let data: Vec<u8> =
        (0..1_048_583u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let big = fs.join(&root, "big.bin");
    let mut w = fs.create(&big, None).unwrap();
    w.write(&data[..100]).unwrap();
    w.write(&data[100..]).unwrap();
    assert_eq!(w.finish(None).unwrap().size, data.len() as u64);
    assert_eq!(std::fs::read(dir.path().join("big.bin")).unwrap(), data);
    let mut r = fs.open_read(&big).unwrap();
    let mut back = Vec::new();
    while let Some(chunk) = r.next_chunk().unwrap() {
        back.extend(chunk);
    }
    assert!(back == data, "the bytes came back changed");
    for i in 0..300 {
        std::fs::write(dir.path().join(format!("n{i:03}")), b"").unwrap();
    }
    let listing = fs.list(&root, 10_000).unwrap();
    assert_eq!(listing.entries.len(), 301);
    assert!(fs.home().unwrap().starts_with('/'));
}
