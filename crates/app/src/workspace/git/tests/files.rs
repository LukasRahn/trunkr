//! The tab Files on a folder of a server: the real `sftp-server` on this disk stands for it, spoken
//! to over its pipes. Where none is installed the tests pass with a note.

use super::*;
use gpui::{Bounds, Pixels};
use trunkr_core::layout::Tab;
use trunkr_sftp::RemoteFs;

const BOX: &str = "build-box";
pub(super) const ALL: &str = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };

pub(super) fn sftp() -> Option<Arc<RemoteFs>> {
    let known = [
        r"C:\Windows\System32\OpenSSH\sftp-server.exe",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/sftp-server",
    ];
    let Some(server) = known.iter().map(PathBuf::from).find(|path| path.is_file()) else {
        eprintln!("no sftp-server on this machine: skipped");
        return None;
    };
    let session = trunkr_sftp::connect::start(&server, &[], &[]).expect("it speaks SFTP");
    Some(Arc::new(RemoteFs::new(session)))
}

/// `folder` as that server names it.
fn there(folder: &str) -> String {
    let folder = folder.replace('\\', "/");
    if cfg!(windows) { format!("/{folder}") } else { folder }
}

/// A window with one SSH pane in `folder` of the server, in no project, and the panel on Files.
pub(super) fn ssh_tab<'a>(
    folder: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let mut loose: Tab = tab(1, "x", "", None);
    loose.tree["ssh"] = json!({"kind": "profile", "id": "p1"});
    loose.tree["sshFolder"] = json!(there(folder));
    let (view, cx) = window(json!([]), vec![loose], cx);
    cx.update(|window, cx| {
        window.activate_window();
        window.record_painted_text(true);
        let main = window.window_handle().downcast::<Workspace>().unwrap();
        Servers::install(main, cx);
        crate::config::update(cx, |c| {
            let mut c = c.clone();
            c.insert(
                "sshProfiles".into(),
                json!([{"id": "p1", "name": BOX, "host": "build.example"}]),
            );
            c
        });
    });
    change(&view, cx, |ws, window, cx| {
        ws.show_side_tab(&ShowSideTab { tab: "files".into() }, window, cx)
    });
    draw(cx);
    (view, cx)
}

pub(super) fn link(link: Link, cx: &mut VisualTestContext) {
    cx.update(|_, cx| Servers::fake("p1", link, None, cx));
    draw(cx);
}

fn retry(cx: &mut VisualTestContext) {
    link(Link::Retry { at: std::time::Instant::now() }, cx);
}

pub(super) fn hand_out(fs: Result<Arc<RemoteFs>, String>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| Servers::fake_files("p1", fs, cx));
}

/// Where the window shows `text`, the last one painted. A longer one may be cut in the middle of
/// it.
pub(super) fn at(text: &str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    draw(cx);
    cx.update(|window, _| {
        let is = |line: &str| {
            let start = line.strip_suffix('\u{2026}').filter(|start| start.len() > 20);
            line == text || start.is_some_and(|start| text.starts_with(start))
        };
        window.painted_text().iter().rev().find(|line| is(&line.text)).map(|line| line.visible)
    })
}

#[track_caller]
pub(super) fn shows(texts: &[&str], cx: &mut VisualTestContext) {
    for text in texts {
        assert!(at(text, cx).is_some(), "{text:?} does not show: {:?}", painted(cx));
    }
}

#[track_caller]
pub(super) fn hides(texts: &[&str], cx: &mut VisualTestContext) {
    for text in texts {
        assert!(at(text, cx).is_none(), "{text:?} shows");
    }
}

pub(super) fn painted(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| window.painted_text().iter().map(|line| line.text.to_string()).collect())
}

#[track_caller]
pub(super) fn press(text: &str, button: MouseButton, cx: &mut VisualTestContext) {
    let Some(at) = at(text, cx) else { panic!("no {text:?}: {:?}", painted(cx)) };
    cx.simulate_mouse_down(at.center(), button, Modifiers::none());
    cx.simulate_mouse_up(at.center(), button, Modifiers::none());
    draw(cx);
}

/// `pick` of the menu of row `name`.
#[track_caller]
pub(super) fn from_menu(name: &str, pick: &str, cx: &mut VisualTestContext) {
    press(name, MouseButton::Right, cx);
    press(pick, MouseButton::Left, cx);
}

/// The open file: its path, its text, and whether something in it is not saved.
pub(super) fn open(
    view: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<(String, String, bool)> {
    draw(cx);
    cx.update(|_, cx| {
        let doc = view.read(cx).files.as_ref()?.read(cx).doc_for_test();
        let doc = doc.read(cx);
        Some((doc.path()?.to_owned(), doc.text(cx).to_string(), doc.is_dirty()))
    })
}

pub(super) fn is(path: &str, text: &str, dirty: bool) -> Option<(String, String, bool)> {
    Some((path.into(), text.into(), dirty))
}

pub(super) fn type_in(view: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let doc = view.read(cx).files.clone().unwrap().read(cx).doc_for_test();
        doc.update(cx, |doc, cx| doc.type_text(text, cx));
        let focus = doc.read(cx).focus(cx);
        window.focus(&focus, cx);
    });
    draw(cx);
}

pub(super) fn save(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" });
    draw(cx);
}

/// Why there is nothing to see, each with its button, as the tab Git says it.
#[gpui::test]
fn files_says_why_a_server_is_out_of_reach(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    let (_view, cx) = ssh_tab(app, cx);
    shows(&["app", "Not connected to build-box", "Connect"], cx);
    link(Link::Connecting, cx);
    shows(&["Connecting to build-box\u{2026}", "Cancel"], cx);
    link(Link::Failed("me@build.example: Permission denied (publickey).".into()), cx);
    shows(&["Login failed", "Connect"], cx);
    // The server is connected, the way to its files is not.
    hand_out(Err("Login needed".into()), cx);
    link(Link::On, cx);
    shows(&["Login needed", "Connect"], cx);
    let Some(fs) = sftp() else { return };
    hand_out(Ok(fs), cx);
    // Nothing tries again by itself.
    cx.executor().advance_clock(Duration::from_secs(30));
    shows(&["Login needed"], cx);
    press("Connect", MouseButton::Left, cx);
    shows(&["Empty folder"], cx);
    hides(&["Login needed", "Connect"], cx);
}

/// Once the server is connected the tab Git reads: it no longer says that it connects.
#[gpui::test]
fn git_reads_as_soon_as_its_server_is_connected(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    let (view, cx) = ssh_tab(app, cx);
    change(&view, cx, |ws, window, cx| {
        ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
    });
    link(Link::Connecting, cx);
    shows(&["Connecting to build-box\u{2026}", "Cancel"], cx);
    // The frame right after, before git there answered.
    cx.update(|window, cx| {
        Servers::fake("p1", Link::On, None, cx);
        window.defer(cx, |window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    });
    let said = painted(cx);
    assert!(said.iter().any(|line| line == "Reading changes\u{2026}"), "{said:?}");
    assert!(!said.iter().any(|line| line == "Cancel"), "{said:?}");
}

/// The tree, a file opened, changed and saved, and what somebody else changes there.
#[gpui::test]
fn a_file_on_a_server_is_read_and_saved(cx: &mut TestAppContext) {
    let Some(fs) = sftp() else { return };
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    let on_disk = |rel: &str| PathBuf::from(app).join(rel);
    std::fs::create_dir(on_disk("src")).unwrap();
    std::fs::write(on_disk("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(on_disk("notes.md"), "one\r\n").unwrap();
    let (view, cx) = ssh_tab(app, cx);
    hand_out(Ok(fs), cx);
    link(Link::On, cx);
    shows(&["src", "notes.md"], cx);
    hides(&["main.rs"], cx);
    press("src", MouseButton::Left, cx);
    press("main.rs", MouseButton::Left, cx);
    assert_eq!(open(&view, cx), is("src/main.rs", "fn main() {}\n", false));
    press("notes.md", MouseButton::Left, cx);
    type_in(&view, "zero ", cx);
    assert_eq!(open(&view, cx), is("notes.md", "zero one\n", true));
    save(cx);
    assert_eq!(open(&view, cx), is("notes.md", "zero one\n", false));
    assert_eq!(std::fs::read(on_disk("notes.md")).unwrap(), b"zero one\r\n");
    // Changed there, by an agent say: the file and the tree follow.
    std::fs::write(on_disk("notes.md"), "from there\n").unwrap();
    std::fs::write(on_disk("new.txt"), "").unwrap();
    cx.executor().advance_clock(Duration::from_secs(11));
    assert_eq!(open(&view, cx), is("notes.md", "from there\n", false));
    shows(&["new.txt"], cx);
    // Not over what somebody else saved meanwhile.
    type_in(&view, "mine ", cx);
    std::fs::write(on_disk("notes.md"), "theirs, and longer\n").unwrap();
    save(cx);
    assert_eq!(std::fs::read(on_disk("notes.md")).unwrap(), b"theirs, and longer\n");
    shows(&["Overwrite"], cx);
}

#[gpui::test]
fn entries_on_a_server_are_made_renamed_and_deleted(cx: &mut TestAppContext) {
    let Some(fs) = sftp() else { return };
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    let on_disk = |rel: &str| PathBuf::from(app).join(rel);
    std::fs::write(on_disk("a.txt"), "a\n").unwrap();
    let (view, cx) = ssh_tab(app, cx);
    hand_out(Ok(fs), cx);
    link(Link::On, cx);
    from_menu("a.txt", "New file\u{2026}", cx);
    cx.simulate_input("docs\\plan.md");
    cx.simulate_keystrokes("enter");
    shows(&["Use / between folders"], cx);
    cx.simulate_keystrokes(ALL);
    cx.simulate_input("docs/plan.md");
    cx.simulate_keystrokes("enter");
    assert_eq!(open(&view, cx), is("docs/plan.md", "", false));
    assert!(on_disk("docs/plan.md").is_file());
    from_menu("docs", "Rename\u{2026}", cx);
    cx.simulate_keystrokes(ALL);
    cx.simulate_input("notes");
    cx.simulate_keystrokes("enter");
    assert_eq!(open(&view, cx), is("notes/plan.md", "", false));
    assert!(on_disk("notes/plan.md").is_file() && !on_disk("docs").exists());
    from_menu("notes", "Copy path", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(format!("{}/notes", there(app))));
    from_menu("a.txt", "New folder\u{2026}", cx);
    cx.simulate_input("notes");
    cx.simulate_keystrokes("enter");
    draw(cx);
    shows(&["A file or folder with that name already exists"], cx);
    from_menu("notes", "Delete\u{2026}", cx);
    shows(&["Delete folder?"], cx);
    press("Delete", MouseButton::Left, cx);
    assert_eq!(open(&view, cx), None, "the file in it closes");
    assert!(!on_disk("notes").exists() && on_disk("a.txt").exists());
    hides(&["notes"], cx);
}

/// A connection that drops takes neither the tree nor what was typed, and what is saved then says
/// so; back again, it is saved over the new one.
#[gpui::test]
fn a_dropped_connection_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (Some(first), Some(second)) = (sftp(), sftp()) else { return };
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    let file = PathBuf::from(app).join("notes.md");
    std::fs::write(&file, "one\n").unwrap();
    let (view, cx) = ssh_tab(app, cx);
    hand_out(Ok(first.clone()), cx);
    link(Link::On, cx);
    press("notes.md", MouseButton::Left, cx);
    type_in(&view, "zero ", cx);
    first.session().disconnect();
    retry(cx);
    shows(&["Not up to date: Reconnecting to build-box\u{2026}", "notes.md"], cx);
    save(cx);
    shows(&["Connection lost"], cx);
    assert_eq!(open(&view, cx), is("notes.md", "zero one\n", true));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
    press("notes.md", MouseButton::Right, cx);
    hides(&["New file\u{2026}"], cx);
    hand_out(Ok(second), cx);
    link(Link::On, cx);
    hides(&["Not up to date: Reconnecting to build-box\u{2026}", "Connection lost"], cx);
    save(cx);
    assert_eq!(open(&view, cx), is("notes.md", "zero one\n", false));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "zero one\n");
    // Given up by the user: the tree goes, the file stays open.
    link(Link::Held, cx);
    shows(&["Not connected to build-box", "Connect"], cx);
    assert_eq!(open(&view, cx), is("notes.md", "zero one\n", false));
}

/// "Open file" of the tab Git, for a file of a repository on a server.
#[gpui::test]
fn a_file_of_a_repository_on_a_server_opens_from_git(cx: &mut TestAppContext) {
    let Some(fs) = sftp() else { return };
    let dir = tempfile::tempdir().unwrap();
    let [repo] = &folders(&dir, ["repo"]);
    let on_disk = |rel: &str| PathBuf::from(repo).join(rel);
    std::fs::create_dir(on_disk("app")).unwrap();
    std::fs::write(on_disk("app/a.txt"), "a\n").unwrap();
    let marks = "one\n<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\n";
    std::fs::write(on_disk("app/both.txt"), marks).unwrap();
    std::fs::write(on_disk("out.txt"), "out\n").unwrap();
    // The pane is in a folder of the repository.
    let folder = PathBuf::from(repo).join("app").to_string_lossy().into_owned();
    let (view, cx) = ssh_tab(&folder, cx);
    let ask = |path: &str, at_mark: bool, cx: &mut VisualTestContext| {
        let git = PathBuf::from("/repo/.git");
        let disk = Disk::Server("p1".into());
        let at = RepoAt { root: there(repo), git_dir: git.clone(), common_dir: git, disk };
        change(&view, cx, |ws, window, cx| ws.open_from_git(at, path.into(), at_mark, window, cx));
        draw(cx);
    };
    ask("app/a.txt", false, cx);
    shows(&["Not connected to build-box"], cx);
    assert_eq!(open(&view, cx), None);
    hand_out(Ok(fs), cx);
    link(Link::On, cx);
    ask("app/a.txt", false, cx);
    assert_eq!(open(&view, cx), is("a.txt", "a\n", false));
    ask("app/both.txt", true, cx);
    assert_eq!(open(&view, cx), is("both.txt", marks, false));
    let caret = cx.update(|_, cx| {
        let doc = view.read(cx).files.clone().unwrap().read(cx).doc_for_test();
        doc.read(cx).caret(cx)
    });
    assert_eq!(caret, 4..4, "at the first mark");
    ask("out.txt", false, cx);
    assert_eq!(open(&view, cx), is("both.txt", marks, false));
    shows(&[crate::files_panel::OUTSIDE], cx);
}

/// What a press on Undo says with the files out of sight, the bin as `emptied` leaves it.
fn undone(emptied: bool, cx: &mut TestAppContext) -> Vec<String> {
    let (dir, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    crate::recycle::TEST_BIN.set(Some(bin.path().to_owned()));
    let [shop] = &folders(&dir, ["shop"]);
    std::fs::write(PathBuf::from(shop).join("a.txt"), "a\n").unwrap();
    let (view, cx) = tabs_in(&[shop], cx);
    cx.update(|window, _| window.record_painted_text(true));
    let tab = |tab: &str, cx: &mut VisualTestContext| {
        let tab = ShowSideTab { tab: tab.into() };
        change(&view, cx, |ws, window, cx| ws.show_side_tab(&tab, window, cx));
    };
    tab("files", cx);
    from_menu("a.txt", "Delete", cx);
    shows(&["Deleted a.txt"], cx);
    if emptied {
        std::fs::remove_dir_all(bin.path()).unwrap();
    }
    tab("git", cx);
    press("Undo", MouseButton::Left, cx);
    painted(cx).into_iter().filter(|text| text.starts_with("a.txt ")).collect()
}

/// WHEN a deleted file is brought back while the files are out of sight, THEN a message says so.
#[gpui::test]
fn what_comes_back_unseen_is_said(cx: &mut TestAppContext) {
    assert_eq!(undone(false, cx), ["a.txt is back"]);
}

/// WHEN the bin was emptied meanwhile, THEN it says that the file did not come back, and nothing
/// says that it did.
#[gpui::test]
fn what_the_bin_lost_is_not_said_to_be_back(cx: &mut TestAppContext) {
    assert_eq!(undone(true, cx), ["a.txt did not come back"]);
}
