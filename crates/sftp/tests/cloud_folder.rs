//! A folder kept in a cloud, as OneDrive keeps one, on a host that runs Windows: spoken to through
//! Windows' own `sftp-server`, in a throwaway folder that Windows takes for a cloud's.

#![cfg(windows)]

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use trunkr_core::sftp::{Kind, LinkTo};
use trunkr_sftp::engine::{Ask, Endpoint, Engine, Snapshot, State};
use trunkr_sftp::fs::remove_tree;
use trunkr_sftp::{Fs, LocalFs, RemoteFs, connect::start};

/// `CF_SYNC_REGISTRATION`.
#[repr(C)]
struct Registration {
    size: u32,
    name: *const u16,
    version: *const u16,
    root_id: *const u8,
    root_id_len: u32,
    file_id: *const u8,
    file_id_len: u32,
    provider: [u8; 16],
}

/// `CF_SYNC_POLICIES`: whole files, folders that are always filled.
#[repr(C)]
struct Policies {
    size: u32,
    hydration: [u16; 2],
    population: [u16; 2],
    in_sync: u32,
    hard_links: u32,
    placeholders: u32,
}

#[link(name = "cldapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn CfRegisterSyncRoot(
        path: *const u16,
        registration: *const Registration,
        policies: *const Policies,
        flags: u32,
    ) -> i32;
    fn CfUnregisterSyncRoot(path: *const u16) -> i32;
    fn CfConvertToPlaceholder(
        file: *mut c_void,
        id: *const u8,
        id_len: u32,
        flags: u32,
        usn: *mut i64,
        overlapped: *mut c_void,
    ) -> i32;
}

fn wide(text: &Path) -> Vec<u16> {
    text.as_os_str().encode_wide().chain([0]).collect()
}

/// A folder of its own that Windows takes for one kept in a cloud, until it is dropped.
struct Cloud(PathBuf);

impl Cloud {
    /// `None`: this Windows keeps none.
    fn new(root: PathBuf) -> Option<Cloud> {
        fs::create_dir(&root).unwrap();
        let (name, version) = (wide(Path::new("a test")), wide(Path::new("1")));
        let registration = Registration {
            size: size_of::<Registration>() as u32,
            name: name.as_ptr(),
            version: version.as_ptr(),
            root_id: b"r".as_ptr(),
            root_id_len: 1,
            file_id: b"r".as_ptr(),
            file_id_len: 1,
            provider: *b"trunkr-sftp-test",
        };
        let policies = Policies {
            size: size_of::<Policies>() as u32,
            hydration: [2, 0],
            population: [3, 0],
            in_sync: 0,
            hard_links: 0,
            placeholders: 0,
        };
        let path = wide(&root);
        // SAFETY: a NUL-terminated path and two structs of the sizes they name, all alive.
        let made = unsafe { CfRegisterSyncRoot(path.as_ptr(), &registration, &policies, 0) };
        (made == 0).then_some(Cloud(root))
    }

    /// Makes `name`, a file or folder in it, one the cloud has too.
    fn keep(&self, name: &str) {
        const MARK_IN_SYNC: u32 = 1;
        const ALWAYS_FULL: u32 = 8;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let path = self.0.join(name);
        let flags = if path.is_dir() { MARK_IN_SYNC | ALWAYS_FULL } else { MARK_IN_SYNC };
        let mut open = OpenOptions::new();
        let file = open.read(true).write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        let file = file.open(&path).unwrap();
        let (usn, wait) = (std::ptr::null_mut(), std::ptr::null_mut());
        let handle = file.as_raw_handle();
        // SAFETY: an open file, an id of the length given, and the two that may be left out.
        let made = unsafe { CfConvertToPlaceholder(handle, b"f".as_ptr(), 1, flags, usn, wait) };
        assert_eq!(made, 0, "{name}: {made:08x}");
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        // SAFETY: a NUL-terminated path.
        unsafe { CfUnregisterSyncRoot(wide(&self.0).as_ptr()) };
    }
}

fn endpoint(fs: Arc<dyn Fs>, id: &str) -> Endpoint {
    Endpoint { fs, label: id.into(), id: id.into() }
}

/// Copies `source` into the folder `dir`; nothing may be asked.
fn copy(from: &Endpoint, source: String, to: &Endpoint, dir: String) -> Snapshot {
    let ask: Ask = Arc::new(|question| panic!("asked about {}", question.dest));
    let engine = Engine::default();
    let id = engine.start(from.clone(), vec![source], to.clone(), dir, ask);
    engine.wait(id).unwrap()
}

/// It is copied, merged into and deleted as any other folder. A junction beside its files is not: that
/// leads somewhere else, and the server gives the same answer for it.
#[test]
fn a_folder_kept_in_a_cloud_is_a_folder_and_no_link() {
    let server = Path::new(r"C:\Windows\System32\OpenSSH\sftp-server.exe");
    let tmp = tempfile::tempdir().unwrap();
    let here = tmp.path().join("here");
    let cloud = Cloud::new(tmp.path().join("cloud")).filter(|_| server.is_file());
    let Some(cloud) = cloud else {
        eprintln!("no sftp-server here, or no cloud folders: skipped");
        return;
    };
    let project = cloud.0.join("Project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("a.txt"), "a").unwrap();
    fs::write(project.join("src").join("b.txt"), "b").unwrap();
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "precious").unwrap();
    // Not of the same second as the junction to it.
    let folder = OpenOptions::new().write(true).custom_flags(0x0200_0000).open(&outside).unwrap();
    folder.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30)).unwrap();
    drop(folder);
    let mut make = std::process::Command::new("cmd");
    make.args(["/C", "mklink", "/J"]).arg(project.join("shared")).arg(&outside);
    assert!(make.output().unwrap().status.success());
    for name in ["Project", r"Project\src", r"Project\a.txt", r"Project\src\b.txt"] {
        cloud.keep(name);
    }

    let at = |path: &Path| format!("/{}", path.to_string_lossy().replace('\\', "/"));
    let session = start(server, &[], &[]).expect("the server speaks SFTP");
    let host = Arc::new(RemoteFs::with_home(session, &at(tmp.path())));
    let kind = |path: &Path| host.lstat(&at(path)).unwrap().unwrap().kind;
    assert_eq!((kind(&cloud.0), kind(&project)), (Kind::Dir, Kind::Dir));
    assert_eq!(kind(&project.join("shared")), Kind::Link);
    let mut listed = host.list(&at(&project), 10).unwrap().entries;
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    let listed: Vec<_> = listed.iter().map(|e| (&*e.name, e.kind, e.link_to)).collect();
    let shared = ("shared", Kind::Link, Some(LinkTo::Dir));
    assert_eq!(listed, [("a.txt", Kind::File, None), shared, ("src", Kind::Dir, None)]);

    let (host_end, here_end) =
        (endpoint(host.clone(), "host"), endpoint(Arc::new(LocalFs::default()), "here"));
    fs::create_dir(&here).unwrap();
    let copied = copy(&host_end, at(&project), &here_end, here.to_string_lossy().into_owned());
    assert_eq!((copied.state, copied.files_done, copied.skipped), (State::Done, 2, 1));
    let copy_here = here.join("Project");
    assert_eq!(fs::read_to_string(copy_here.join("src").join("b.txt")).unwrap(), "b");
    assert!(!copy_here.join("shared").exists());

    // Onto the one there: into it, without a question.
    for name in ["a.txt", r"src\b.txt"] {
        fs::rename(copy_here.join(name), copy_here.join(name.replace(".txt", "2.txt"))).unwrap();
    }
    let source = copy_here.to_string_lossy().into_owned();
    let merged = copy(&here_end, source, &host_end, at(&cloud.0));
    assert_eq!((merged.state, merged.files_done, merged.skipped), (State::Done, 2, 0));
    assert_eq!(fs::read_to_string(project.join("src").join("b2.txt")).unwrap(), "b");
    assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "a");

    remove_tree(&*host, &at(&project), &|| false).unwrap();
    assert!(!project.exists());
    assert_eq!(fs::read_to_string(outside.join("keep.txt")).unwrap(), "precious");
}
