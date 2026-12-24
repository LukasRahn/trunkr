use super::*;
use serde_json::json;
use std::fs::File;
use tempfile::TempDir;

/// The temp folder's real path, as git writes one: macOS's lies behind the link `/var`.
fn real(tmp: &TempDir) -> PathBuf {
    let real = tmp.path().canonicalize().unwrap();
    let verbatim = real.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from);
    verbatim.unwrap_or(real)
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn profiles(base: &Path) -> Vec<Profile> {
    let profile = |id: &str, label: &str| Profile {
        id: id.into(),
        label: label.into(),
        root: base.join("claude").join(id),
    };
    vec![profile("default", "System"), profile("acct-1", "Work")]
}

/// Claude Code's memory folder for `checkout` in `profile`, made as Claude Code makes it.
fn claude_made(profile: &Profile, checkout: &Path) -> PathBuf {
    let project = mangle_project_dir(&text(checkout));
    let dir = profile.root.join("projects").join(project).join("memory");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A file's name while it is being written.
fn part(name: &str) -> String {
    format!("{PART_PREFIX}{name}")
}

fn repo(at: &Path) -> PathBuf {
    fs::create_dir_all(at.join(".git").join("worktrees")).unwrap();
    at.to_path_buf()
}

/// A linked worktree as `git worktree add` makes it.
fn worktree(common: &Path, at: &Path) -> PathBuf {
    let git_dir = common.join("worktrees").join(at.file_name().unwrap());
    fs::create_dir_all(&git_dir).unwrap();
    fs::create_dir_all(at).unwrap();
    fs::write(at.join(".git"), format!("gitdir: {}\n", text(&git_dir))).unwrap();
    fs::write(git_dir.join("commondir"), "../..\n").unwrap();
    fs::write(git_dir.join("gitdir"), format!("{}\n", text(&at.join(".git")))).unwrap();
    at.to_path_buf()
}

fn config(workspaces: &[(&str, &Path)]) -> Map<String, Value> {
    let list: Vec<Value> =
        workspaces.iter().map(|(id, root)| json!({"id": id, "rootCwd": text(root)})).collect();
    json!({ "workspaces": list }).as_object().unwrap().clone()
}

/// The memory folder `find` gives, or a panic naming what it gave instead.
fn here(found: Found) -> MemoryFolder {
    match found {
        Found::Here(m) => m,
        other => panic!("not found here: {other:?}"),
    }
}

#[test]
fn a_workspace_on_a_worktree_or_inside_a_repository_has_the_repositorys_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("code").join("app"));
    let wt = worktree(&root.join(".git"), &base.join("code").join("app-fix"));
    let sub = root.join("src");
    fs::create_dir_all(&sub).unwrap();
    let bare = base.join("code").join("lib.git");
    fs::create_dir_all(bare.join("worktrees")).unwrap();
    let bare_wt = worktree(&bare, &base.join("code").join("lib"));
    let cfg = config(&[("a", &root), ("b", &wt), ("c", &sub), ("d", &bare_wt)]);
    let memory = claude_made(&p[0], &root);
    let bare_memory = claude_made(&p[0], &bare);
    let find = |key: &str| here(find(key, "default", &cfg, &p, ""));
    let (a, b, c) = (find("ws:a"), find("ws:b"), find("ws:c"));
    assert_eq!((&a.dir, &b.dir, &c.dir), (&memory, &memory, &memory));
    assert_eq!(b.checkout, root);
    assert_eq!(find("ws:d").dir, bare_memory);
    assert!(a.at_checkout());
    assert!(!b.at_checkout() && !c.at_checkout());
    // Another account's memory of the same checkout is its own folder.
    let work = claude_made(&p[1], &root);
    assert_eq!(here(super::find("ws:b", "acct-1", &cfg, &p, "")).dir, work);
}

#[test]
fn a_moved_worktree_and_a_submodule_have_their_own_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("app"));
    let old = worktree(&root.join(".git"), &base.join("old"));
    let moved = base.join("moved");
    fs::rename(old, &moved).unwrap();
    let modules = root.join(".git").join("modules").join("sub");
    fs::create_dir_all(&modules).unwrap();
    let submodule = root.join("sub");
    fs::create_dir_all(&submodule).unwrap();
    fs::write(submodule.join(".git"), format!("gitdir: {}\n", text(&modules))).unwrap();
    claude_made(&p[0], &root);
    let (moved_memory, sub_memory) = (claude_made(&p[0], &moved), claude_made(&p[0], &submodule));
    let cfg = config(&[("m", &moved), ("s", &submodule)]);
    assert_eq!(here(find("ws:m", "default", &cfg, &p, "")).dir, moved_memory);
    assert_eq!(here(find("ws:s", "default", &cfg, &p, "")).dir, sub_memory);
}

#[test]
fn a_relinked_workspace_is_the_memory_of_this_devices_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let here_root = repo(&base.join("projects-here").join("app"));
    let memory = claude_made(&p[0], &here_root);
    let mut cfg = config(&[("a", Path::new("/Users/other/app"))]);
    cfg.insert("pathLinks".into(), json!({"links": {"workspace:a": text(&here_root)}}));
    assert_eq!(here(find("ws:a", "default", &cfg, &p, "")).dir, memory);
}

#[test]
fn a_bucket_waits_while_claude_code_has_no_memory_for_it_or_the_folder_is_not_here() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("app"));
    let cfg = config(&[
        ("a", &root),
        ("gone", &base.join("gone")),
        ("share", Path::new(r"\\server\share\app")),
        ("share2", Path::new("//server/share/app")),
    ]);
    let find = |key: &str| find(key, "default", &cfg, &p, "");
    assert_eq!(find("ws:a"), Found::Waits(Wait::Claude));
    // A project folder of transcripts alone is not memory.
    let memory = claude_made(&p[0], &root);
    fs::remove_dir(&memory).unwrap();
    assert_eq!(find("ws:a"), Found::Waits(Wait::Claude));
    fs::create_dir(&memory).unwrap();
    assert!(matches!(find("ws:a"), Found::Here(_)));
    assert_eq!(find("ws:gone"), Found::Waits(Wait::Folder));
    assert_eq!(find("ws:share"), Found::Waits(Wait::Folder));
    assert_eq!(find("ws:share2"), Found::Waits(Wait::Folder));
}

/// A link (Unix) or junction (Windows) at `link` to the folder `target`.
fn link_dir(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn a_memory_folder_through_a_link_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let (root, other) = (repo(&base.join("app")), repo(&base.join("other")));
    let memory = claude_made(&p[0], &root);
    fs::remove_dir(&memory).unwrap();
    let elsewhere = base.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    link_dir(&memory, &elsewhere);
    // The project folder as a link, too.
    let project = claude_made(&p[0], &other).parent().unwrap().to_path_buf();
    fs::remove_dir_all(&project).unwrap();
    fs::create_dir_all(elsewhere.join("memory")).unwrap();
    link_dir(&project, &elsewhere);
    let cfg = config(&[("a", &root), ("o", &other)]);
    assert_eq!(find("ws:a", "default", &cfg, &p, ""), Found::Waits(Wait::Claude));
    assert_eq!(find("ws:o", "default", &cfg, &p, ""), Found::Waits(Wait::Claude));
}

#[test]
fn a_workspace_behind_a_link_waits_whatever_memory_its_old_name_has() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("moved").join("app"));
    // Claude Code kept memory under the old name, then the folder moved and a link took its place.
    claude_made(&p[0], &base.join("dev").join("app"));
    claude_made(&p[0], &root);
    link_dir(&base.join("dev"), &base.join("moved"));
    let cfg = config(&[("a", &base.join("dev").join("app"))]);
    assert_eq!(find("ws:a", "default", &cfg, &p, ""), Found::Waits(Wait::Folder));
}

#[test]
fn a_picked_folder_maps_the_home_folder_to_each_devices_own() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let (home_a, home_b) = (base.join("home-a"), base.join("home-b"));
    let notes_b = home_b.join("notes");
    fs::create_dir_all(home_a.join("notes")).unwrap();
    fs::create_dir_all(&notes_b).unwrap();
    let (ha, hb) = (text(&home_a), text(&home_b));
    let key = folder_key(&text(&home_a.join("notes")), &ha).unwrap();
    assert_eq!(key, "folder:~/notes");
    assert_eq!(folder_key(&format!("{ha}/"), &ha).as_deref(), Some("folder:~"));
    let cfg = Map::new();
    let memory_b = claude_made(&p[0], &notes_b);
    assert_eq!(here(find(&key, "default", &cfg, &p, &hb)).dir, memory_b);
    let home_memory = claude_made(&p[0], &home_b);
    assert_eq!(here(find("folder:~", "default", &cfg, &p, &hb)).dir, home_memory);
    // Not known yet: it waits.
    assert_eq!(find(&key, "default", &cfg, &p, ""), Found::Waits(Wait::Folder));
    // Re-linked elsewhere on this device.
    let other = base.join("other-notes");
    fs::create_dir_all(&other).unwrap();
    let other_memory = claude_made(&p[0], &other);
    let mut linked = Map::new();
    linked.insert("pathLinks".into(), json!({"links": {"memory:~/notes": text(&other)}}));
    assert_eq!(here(find(&key, "default", &linked, &p, &hb)).dir, other_memory);
    // Outside the home folder: absolute, with `/` between segments.
    let outside = folder_key(&text(&other), &hb).unwrap();
    assert_eq!(outside, format!("folder:{}", text(&other).replace('\\', "/")));
    assert_eq!(here(find(&outside, "default", &cfg, &p, &hb)).dir, other_memory);
}

#[test]
fn a_folder_key_outside_the_grammar_is_never_used() {
    for good in ["folder:~", "folder:~/a/b.c", "folder:/opt/x", "folder:C:/Users/x", "ws:ws-1"] {
        assert!(Key::parse(good).is_some(), "{good}");
    }
    let bad = [
        "folder:~/../x",
        "folder:/a/./b",
        "folder:/a/../b",
        "folder://server/share",
        r"folder:\\server\share",
        "folder:relative/x",
        "folder:~user/x",
        "folder:~/a/",
        "folder:~/a//b",
        "folder:/",
        "folder:C:",
        "folder:C:/",
        r"folder:~/a\b",
        "folder:/a:b",
        "folder:/a\u{0}b",
        "ws:",
        "workspace:x",
        "",
    ];
    let tmp = tempfile::tempdir().unwrap();
    let p = profiles(&real(&tmp));
    for key in bad {
        assert_eq!(Key::parse(key), None, "{key:?}");
        assert_eq!(find(key, "default", &Map::new(), &p, "/home/me"), Found::Skipped, "{key:?}");
    }
    assert_eq!(folder_key(r"\\server\share\x", r"C:\Users\me"), None);
    assert_eq!(folder_key("//server/share/x", "/home/me"), None);
    assert_eq!(folder_key(r"C:\x\..\y", r"C:\Users\me"), None);
    assert_eq!(folder_key(r"C:\Users\me\code", r"C:\Users\me").as_deref(), Some("folder:~/code"));
    assert_eq!(folder_key(r"D:\work\x", r"C:\Users\me").as_deref(), Some("folder:D:/work/x"));
}

#[test]
fn an_account_or_workspace_not_on_this_device_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("app"));
    claude_made(&p[0], &root);
    let cfg = config(&[("a", &root)]);
    assert_eq!(find("ws:a", "acct-gone", &cfg, &p, ""), Found::Skipped);
    assert_eq!(find("ws:unknown", "default", &cfg, &p, ""), Found::Skipped);
    let no_folder = json!({"workspaces": [{"id": "x"}]}).as_object().unwrap().clone();
    assert_eq!(find("ws:x", "default", &no_folder, &p, ""), Found::Skipped);
}

#[test]
fn one_workspace_owns_a_shared_memory_folder_the_same_on_every_device() {
    let s = |id, has_base, in_vault, at_checkout| Sharer { id, has_base, in_vault, at_checkout };
    // The one on the checkout, in whatever order a device keeps them.
    let a = [s("b", false, false, false), s("z", false, false, true), s("a", false, false, false)];
    let mut b = a;
    b.reverse();
    assert_eq!(owner(&a), Some("z"));
    assert_eq!(owner(&b), Some("z"));
    // None on it: the smallest id.
    assert_eq!(owner(&[s("b", false, false, false), s("a", false, false, false)]), Some("a"));
    // A key the vault holds beats the checkout: a device that joins later syncs it under it.
    assert_eq!(owner(&[s("a", false, false, true), s("c", false, true, false)]), Some("c"));
    assert_eq!(owner(&[s("d", false, true, false), s("c", false, true, false)]), Some("c"));
    // An owner with a base keeps it, whoever was saved later.
    let kept = [s("a", false, true, true), s("x", true, false, false)];
    assert_eq!(owner(&kept), Some("x"));
    assert_eq!(owner(&[]), None);
}

#[test]
fn a_memory_folder_made_again_has_another_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real(&tmp);
    let p = profiles(&base);
    let root = repo(&base.join("app"));
    let memory = claude_made(&p[0], &root);
    let cfg = config(&[("a", &root)]);
    let id = || here(find("ws:a", "default", &cfg, &p, "")).id;
    let first = id();
    assert_eq!(id(), first, "the same folder");
    // Windows tells them apart at once (the creation time alone repeats within a clock tick);
    // elsewhere a birth time a tick later (see `folder_id`).
    let (tries, pause) = if cfg!(windows) { (50, 0) } else { (3, 50) };
    let mut last = first;
    for _ in 0..tries {
        fs::remove_dir_all(&memory).unwrap();
        std::thread::sleep(Duration::from_millis(pause));
        fs::create_dir(&memory).unwrap();
        let now = id();
        assert_ne!(now, last);
        last = now;
    }
}

fn set_mtime(path: &Path, t: SystemTime) {
    File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

/// Whether the file system tells `a.md` from `A.md`.
fn case_sensitive(dir: &Path) -> bool {
    fs::write(dir.join("probe.tmp"), "").unwrap();
    let sensitive = !dir.join("PROBE.tmp").exists();
    fs::remove_file(dir.join("probe.tmp")).unwrap();
    sensitive
}

#[test]
fn only_notes_every_system_can_hold_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "# Memory Index\n\n- [Good](good.md) — fine\n").unwrap();
    fs::write(dir.join("good.md"), "---\nname: Good\n---\nhello").unwrap();
    let at = UNIX_EPOCH + Duration::from_millis(1_764_000_000_123);
    set_mtime(&dir.join("good.md"), at);
    fs::write(dir.join("big.md"), vec![b'a'; MAX_NOTE_BYTES + 1]).unwrap();
    fs::write(dir.join("bin.md"), [0xff, 0xfe, b'x']).unwrap();
    fs::write(dir.join("My Note.md"), "spaces").unwrap();
    fs::write(dir.join("notes.txt"), "no note").unwrap();
    fs::write(dir.join(part("1")), "a write's").unwrap();
    let mut unseen = vec!["My Note.md", "big.md", "bin.md"];
    if case_sensitive(&dir) {
        fs::write(dir.join("Dup.md"), "one").unwrap();
        fs::write(dir.join("dup.md"), "two").unwrap();
        unseen.extend(["Dup.md", "dup.md"]);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("good.md"), dir.join("link.md")).unwrap();
        unseen.push("link.md");
    }
    let read = read_bucket(&dir).unwrap();
    let names: Vec<&str> = read.notes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["good.md"]);
    assert_eq!(read.notes[0].text, "---\nname: Good\n---\nhello");
    assert_eq!(read.notes[0].at, 1_764_000_000_123);
    unseen.sort_unstable();
    assert_eq!(read.unseen, unseen);
    assert!(read.index.contains("[Good](good.md)"));
    // A note at the cap is one.
    fs::write(dir.join("big.md"), vec![b'a'; MAX_NOTE_BYTES]).unwrap();
    assert!(read_bucket(&dir).unwrap().notes.iter().any(|n| n.name == "big.md"));
}

#[test]
fn an_index_that_is_not_text_leaves_the_bucket_unread_and_unwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), [0xff, 0xfe]).unwrap();
    fs::write(dir.join("a.md"), "a").unwrap();
    assert!(read_bucket(&dir).is_err());
    let put = put_note(&dir, "new.md", "text", None, None);
    assert!(matches!(put, Err(WriteError::Io(_))), "{put:?}");
    assert!(!dir.join("new.md").exists(), "no note without its row");
    assert_eq!(parts(&dir), 0);
}

fn parts(dir: &Path) -> usize {
    let names = fs::read_dir(dir).unwrap().flatten();
    names.filter(|e| e.file_name().to_string_lossy().starts_with(PART_PREFIX)).count()
}

fn stamp_of(dir: &Path, name: &str) -> Stamp {
    let read = read_bucket(dir).unwrap();
    read.notes.into_iter().find(|n| n.name == name).expect("no note").stamp
}

#[test]
fn a_note_claude_code_changed_since_the_read_is_left_as_it_wrote_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    let note = dir.join("role.md");
    fs::write(&note, "version aaaa").unwrap();
    let stamp = stamp_of(&dir, "role.md");
    // The same length, and the time it had: only the bytes tell.
    let was = mtime(&note);
    fs::write(&note, "version bbbb").unwrap();
    set_mtime(&note, was);
    assert_eq!(mtime(&note), was);
    let put = put_note(&dir, "role.md", "from the vault", None, Some(stamp));
    assert!(matches!(put, Err(WriteError::Changed)), "{put:?}");
    assert_eq!(fs::read_to_string(&note).unwrap(), "version bbbb");
    let removed = remove_note(&dir, "role.md", stamp);
    assert!(matches!(removed, Err(WriteError::Changed)), "{removed:?}");
    assert!(note.exists());
    // Read again, it is written, whole, with nothing left beside it.
    let stamp = stamp_of(&dir, "role.md");
    put_note(&dir, "role.md", "from the vault", None, Some(stamp)).unwrap();
    assert_eq!(fs::read_to_string(&note).unwrap(), "from the vault");
    assert_eq!(parts(&dir), 0);
}

/// A note already here whose row the user removed gets no made one when its text changes.
#[test]
fn a_changed_note_without_a_row_gets_none_made() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "# Memory Index\n").unwrap();
    fs::write(dir.join("x.md"), "---\nname: X\ndescription: about x\n---\nold").unwrap();
    let stamp = stamp_of(&dir, "x.md");
    let text = "---\nname: X\ndescription: about x\n---\nnew";
    assert_eq!(put_note(&dir, "x.md", text, None, Some(stamp)).unwrap(), None);
    assert_eq!(fs::read_to_string(dir.join("MEMORY.md")).unwrap(), "# Memory Index\n");
    assert_eq!(fs::read_to_string(dir.join("x.md")).unwrap(), text);
}

#[test]
fn a_new_note_never_writes_over_a_name_taken_in_any_case() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("Foo.md"), "Claude's").unwrap();
    let put = put_note(&dir, "foo.md", "the vault's", None, None);
    assert!(matches!(put, Err(WriteError::Changed)), "{put:?}");
    assert_eq!(fs::read_to_string(dir.join("Foo.md")).unwrap(), "Claude's");
    let put = put_note(&dir, "Foo.md", "the vault's", None, None);
    assert!(matches!(put, Err(WriteError::Changed)), "{put:?}");
    let body = "---\nname: Bar\ndescription: the bar\n---\nbody";
    let row = put_note(&dir, "bar.md", body, None, None).unwrap();
    assert_eq!(row.as_deref(), Some("- [Bar](bar.md) — the bar"), "the row it made");
    assert_eq!(fs::read_to_string(dir.join("bar.md")).unwrap(), body);
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert_eq!(index, "# Memory Index\n\n- [Bar](bar.md) — the bar\n");
    assert_eq!(parts(&dir), 0);
}

#[test]
fn a_notes_row_replaces_its_old_one_in_place_and_is_never_more_than_its_own_line() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    let index = "# Memory Index\r\n\r\n- [Old](a.md) — old\r\n- [B](b.md) — b\r\n";
    fs::write(dir.join("MEMORY.md"), index).unwrap();
    fs::write(dir.join("a.md"), "a").unwrap();
    let stamp = stamp_of(&dir, "a.md");
    let row = put_note(&dir, "a.md", "a, changed", Some("- [New](a.md) — new"), Some(stamp));
    assert_eq!(row.unwrap().as_deref(), Some("- [New](a.md) — new"));
    let want = "# Memory Index\r\n\r\n- [New](a.md) — new\r\n- [B](b.md) — b\r\n";
    assert_eq!(fs::read_to_string(dir.join("MEMORY.md")).unwrap(), want);
    // No row given and one there: the index stays as it is, and that row is the note's.
    let stamp = stamp_of(&dir, "a.md");
    let row = put_note(&dir, "a.md", "a, again", None, Some(stamp)).unwrap();
    assert_eq!(row.as_deref(), Some("- [New](a.md) — new"));
    assert_eq!(fs::read_to_string(dir.join("MEMORY.md")).unwrap(), want);
    let long = format!("- [C](c.md) — {}", "x".repeat(MAX_ROW_BYTES));
    let rows = ["- [X](other.md) — x", "- [C](c.md)\n- [Evil](evil.md)", "c.md", "- [C](c.md)\r"];
    for row in rows.into_iter().chain([long.as_str()]) {
        let put = put_note(&dir, "c.md", "c", Some(row), None);
        assert!(matches!(put, Err(WriteError::Refused)), "{row:?}: {put:?}");
    }
    for name in ["../x.md", "MEMORY.md", "My Note.md", "con.md", "x.txt"] {
        let put = put_note(&dir, name, "x", None, None);
        assert!(matches!(put, Err(WriteError::Refused)), "{name}: {put:?}");
    }
    let big = "a".repeat(MAX_NOTE_BYTES + 1);
    assert!(matches!(put_note(&dir, "c.md", &big, None, None), Err(WriteError::Refused)));
    assert!(!dir.join("c.md").exists());
}

#[test]
fn an_index_changed_meanwhile_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "# Memory Index\n").unwrap();
    let (_, seen) = read_index(&dir).unwrap();
    fs::write(dir.join("MEMORY.md"), "# Memory Index\n- [C](c.md)\n").unwrap();
    let wrote = write_index_if(&dir, "mine", seen);
    assert!(matches!(wrote, Err(WriteError::Changed)), "{wrote:?}");
    assert_eq!(fs::read_to_string(dir.join("MEMORY.md")).unwrap(), "# Memory Index\n- [C](c.md)\n");
    // One that was not there and came meanwhile, too.
    fs::remove_file(dir.join("MEMORY.md")).unwrap();
    let (_, none) = read_index(&dir).unwrap();
    fs::write(dir.join("MEMORY.md"), "Claude's").unwrap();
    assert!(matches!(write_index_if(&dir, "mine", none), Err(WriteError::Changed)));
}

#[test]
fn a_delete_takes_the_row_and_then_the_note() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "# Memory Index\n\n- [A](a.md) — a\n- [B](b.md) — b\n")
        .unwrap();
    fs::write(dir.join("a.md"), "a").unwrap();
    let stamp = stamp_of(&dir, "a.md");
    // Changed meanwhile: note and row stay.
    fs::write(dir.join("a.md"), "a!").unwrap();
    assert!(matches!(remove_note(&dir, "a.md", stamp), Err(WriteError::Changed)));
    assert!(dir.join("a.md").exists());
    assert!(fs::read_to_string(dir.join("MEMORY.md")).unwrap().contains("(a.md)"));
    let stamp = stamp_of(&dir, "a.md");
    remove_note(&dir, "a.md", stamp).unwrap();
    assert!(!dir.join("a.md").exists());
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert_eq!(index, "# Memory Index\n\n- [B](b.md) — b\n");
}

#[test]
fn parts_older_than_a_day_are_swept_and_younger_ones_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    let old = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let [stale, fresh, note] = ["old", "new", "x.md"].map(part);
    for name in ["old.md", &stale, &fresh, &note] {
        fs::write(dir.join(name), "x").unwrap();
    }
    for name in ["old.md", &stale, &note] {
        set_mtime(&dir.join(name), old);
    }
    sweep_parts(&dir);
    assert!(!dir.join(&stale).exists());
    assert!(dir.join(&fresh).exists());
    assert!(dir.join("old.md").exists());
    assert!(dir.join(&note).exists(), "a note, whatever its name starts with");
}

#[test]
fn a_row_made_from_a_notes_frontmatter_names_that_note_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    // A title that would link another file: the stem instead, and no more rows on a rewrite.
    let hostile = "---\nname: X](victim.md) y\ndescription: d\n---\nbody";
    put_note(&dir, "new.md", hostile, None, None).unwrap();
    let stamp = stamp_of(&dir, "new.md");
    put_note(&dir, "new.md", &format!("{hostile}!"), None, Some(stamp)).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert_eq!(index, "# Memory Index\n\n- [new](new.md) — d\n");
    // A description of any length: the row stays within the cap and names the note.
    let long = format!("---\nname: Long\ndescription: {}\n---\n", "é".repeat(100 * 1024));
    put_note(&dir, "long.md", &long, None, None).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    let row = index.lines().find(|l| l.contains("(long.md)")).unwrap();
    assert!(row.len() <= MAX_ROW_BYTES, "{}", row.len());
    assert!(row.starts_with("- [Long](long.md) — éé"));
}

#[test]
fn a_crlf_index_keeps_its_line_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "# Memory Index\r\n\r\n- [A](a.md) — a\r\n").unwrap();
    put_note(&dir, "b.md", "b", Some("- [B](b.md) — b"), None).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert_eq!(index, "# Memory Index\r\n\r\n- [A](a.md) — a\r\n- [B](b.md) — b\r\n");
    fs::write(dir.join("a.md"), "a").unwrap();
    remove_note(&dir, "a.md", stamp_of(&dir, "a.md")).unwrap();
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert_eq!(index, "# Memory Index\r\n\r\n- [B](b.md) — b\r\n");
}

/// #849: a program that holds the note while the round moves its text over it keeps
/// the note: the move is refused, and the program's write lands. The note stays held through the
/// whole round and is written after it: a writer thread on a timer raced the round on a busy
/// machine, and a note let go just before the move was rightly replaced.
#[cfg(windows)]
#[test]
fn a_program_holding_the_note_during_the_move_keeps_its_write() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(&tmp);
    fs::write(dir.join("MEMORY.md"), "- [X](x.md) — x\n").unwrap();
    fs::write(dir.join("x.md"), "as the round read it").unwrap();
    let stamp = stamp_of(&dir, "x.md");
    // Opened for writing, read and write shared, delete not.
    let mut held = OpenOptions::new().write(true).share_mode(3).open(dir.join("x.md")).unwrap();
    let put = put_note(&dir, "x.md", "the vault's", None, Some(stamp));
    assert!(matches!(put, Err(WriteError::Io(_))), "{put:?}");
    held.set_len(0).unwrap();
    held.write_all(b"what the other program wrote meanwhile").unwrap();
    drop(held);
    let now = fs::read_to_string(dir.join("x.md")).unwrap();
    assert_eq!(now, "what the other program wrote meanwhile");
    assert_eq!(parts(&dir), 0);
}

/// The kept identity leaves out the volume's number (macOS numbers volumes as they mount); the
/// number stays beside it for one round's grouping.
#[cfg(unix)]
#[test]
fn a_folders_kept_identity_holds_no_volume_number() {
    use std::os::unix::fs::MetadataExt;
    let tmp = TempDir::new().unwrap();
    let meta = fs::symlink_metadata(tmp.path()).unwrap();
    let (id, disk) = folder_id(tmp.path(), &meta).unwrap();
    assert_eq!(disk, meta.dev().to_string());
    assert!(id.starts_with(&format!("{}:", meta.ino())), "{id}");
    assert_eq!(id.split(':').count(), 2, "{id}");
}

/// #849: a folder Windows cannot open for its index has no identity, so its
/// bucket waits rather than reading as a folder made again.
#[cfg(windows)]
#[test]
fn a_folder_that_cannot_be_opened_has_no_identity() {
    let tmp = TempDir::new().unwrap();
    let meta = fs::symlink_metadata(tmp.path()).unwrap();
    assert!(folder_id(tmp.path(), &meta).is_some());
    assert!(folder_id(&tmp.path().join("gone"), &meta).is_none());
}

#[test]
fn a_folder_change_shows_in_its_signature() {
    let dir = tempfile::tempdir().unwrap();
    let empty = signature(dir.path());
    fs::write(dir.path().join("a.md"), "x").unwrap();
    let one = signature(dir.path());
    assert_ne!(empty, one);
    assert_eq!(one, signature(dir.path()));
    fs::write(dir.path().join("a.md"), "xy").unwrap();
    assert_ne!(one, signature(dir.path()));
}
