//! Worktrees from their last commit on: a merged pull request is finished, the others go along with the
//! main branch, two that change the same lines say so, and many are cleaned up at once. A real git, and
//! a GitHub of the test's own.

use std::time::Instant;

use trunkr_core::projects::Place;
use trunkr_pulse::{Key, PulseInfo};

use super::pulls::{Hub, at_github, check, in_front, pull, seen};
use super::*;
use crate::workspace::projects::Wish;
use crate::workspace::projects::tests::shown;

/// The project "shop" on its branch `main`, with a worktree beside it on each of `names`. Each has one
/// commit, which is at the remote too, and a tab: pane 1 is in the project's own folder, 2 in the first
/// worktree and so on.
struct Shop {
    shop: String,
    other: String,
    beside: Vec<String>,
    hub: Arc<Mutex<Hub>>,
}

fn with_worktrees<'a>(
    dir: &tempfile::TempDir,
    names: &[&str],
    cx: &'a mut TestAppContext,
) -> (Shop, Entity<Workspace>, &'a mut VisualTestContext) {
    let all = &folders(dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, _, other] = all.clone();
    git(&shop, &["checkout", "-q", "main"]);
    git(&shop, &["branch", "-q", "-u", "origin/main"]);
    std::fs::write(Path::new(&shop).join(".git/info/exclude"), "target/\n").unwrap();
    let make = |name: &&str| {
        let folder = PathBuf::from(&shop).with_file_name(name).to_string_lossy().into_owned();
        git(&shop, &["worktree", "add", "-q", "-b", name, &folder, "main"]);
        commit(&folder, &format!("{name}.txt"), "one\n", name);
        git(&folder, &["push", "-q", "-u", "origin", name]);
        folder
    };
    let beside: Vec<String> = names.iter().map(make).collect();
    let one = json!({"rows": 1, "cols": 1});
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop, "grid": one}]);
    let folders = std::iter::once(&shop).chain(&beside).zip(1..);
    let tabs = folders.map(|(folder, id)| tab(id, "x", folder, None)).collect();
    let (view, cx) = window(entries, tabs, cx);
    cx.simulate_resize(gpui::size(gpui::px(1600.0), gpui::px(1000.0)));
    cx.update(|window, _| window.activate_window());
    wait_until_ended(&view, cx);
    draw(cx);
    (Shop { shop, other, beside, hub }, view, cx)
}

impl Shop {
    /// The one pull request there is.
    fn pull(&self, branch: &str, head: &str, state: &str, checks: Option<&str>) {
        let mut pull = pull(5, branch, head);
        pull["state"] = json!(state);
        let rollup = checks.map(|state| json!({"state": state}));
        pull["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": rollup}}]});
        self.hub.lock().unwrap().pull = Some(pull);
    }

    /// GitHub takes in `branch` as one commit, and deletes it.
    fn take_in(&self, branch: &str) {
        self.main_gets(|other| {
            git(other, &["merge", "-q", "--squash", &format!("origin/{branch}")]);
            git(other, &["commit", "-qm", &format!("{branch} (#5)")]);
        });
        git(&self.other, &["push", "-q", "origin", &format!(":{branch}")]);
    }

    /// Somebody else pushes to `main`.
    fn main_gets(&self, does: impl FnOnce(&str)) {
        let other = &self.other;
        git(other, &["fetch", "-q", "origin"]);
        git(other, &["checkout", "-q", "-B", "main", "origin/main"]);
        does(other);
        git(other, &["push", "-q", "origin", "main"]);
    }
}

type Said = Vec<(String, String)>;

fn messages(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Said {
    cx.update(|_, cx| view.read(cx).messages())
}

fn say(title: &str, line: &str) -> (String, String) {
    (title.to_owned(), line.to_owned())
}

/// Looks at the rows again and again until `done`.
fn until(
    view: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    done: impl Fn(&Workspace, &App) -> bool,
) {
    let from = Instant::now();
    loop {
        draw(cx);
        if cx.update(|_, cx| done(view.read(cx), cx)) {
            return;
        }
        if from.elapsed() > Duration::from_secs(30) {
            panic!("{:?}\n{:?}", messages(view, cx), shown(cx));
        }
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(100));
        change(view, cx, |ws, _, cx| ws.look_at_work_anew(cx));
    }
}

fn until_says(view: &Entity<Workspace>, wanted: &[(String, String)], cx: &mut VisualTestContext) {
    until(view, cx, |ws, _| ws.messages() == wanted);
}

/// Presses the button of the newest message: its first, or the one beside that.
fn press_on(view: &Entity<Workspace>, first: bool, cx: &mut VisualTestContext) {
    crate::workspace::messages::tests::a_moment(cx);
    let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no message");
    let key = if first { "message-action" } else { "message-or" };
    click(format!("button:{key}-{id}").leak(), cx);
}

/// Claude Code sits at its prompt in pane `pane`.
fn waits_in(view: &Entity<Workspace>, pane: u64, cx: &mut VisualTestContext) {
    let rule = "\u{2500}".repeat(12);
    let screen =
        format!("\x1b[?2004h\x1b[2J\x1b[H\u{25cf} ok\r\n\r\n{rule}\r\n\u{276f} \r\n{rule}");
    cx.update(|_, cx| {
        let pane = view.read(cx).panes[&pane].view.read(cx);
        pane.feed_output(screen.as_bytes());
        pane.take_sent();
    });
    let info = PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..Default::default() };
    crate::workspace::pulse::tests::set_info(view, pane, info, cx);
    draw(cx);
}

/// What it got there, with the Enter after it.
fn got_in(view: &Entity<Workspace>, pane: u64, cx: &mut VisualTestContext) -> String {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let got = cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).take_sent());
    got.replace("\x1b[200~", "").replace("\x1b[201~", "").replace('\r', "\n")
}

/// Merged while nobody looked: one message, whose "Finish" brings `main` up to date and takes the
/// worktree, its branch and its tab away. What would be lost is asked about first, and Undo brings all
/// of it back.
#[gpui::test]
fn a_merged_pull_request_is_finished_and_comes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["pay"], cx);
    let pay = &at.beside[0];
    let tip = head(pay);
    at.pull("pay", &tip, "OPEN", None);
    until(&view, cx, |ws, _| ws.work_at((0, 1)).pull.is_some());
    assert_eq!(messages(&view, cx), Said::new());
    at.take_in("pay");
    at.pull("pay", &tip, "MERGED", None);
    until_says(&view, &[say("#5 was merged", "Add b")], cx);

    let notes = Path::new(pay).join("notes.txt");
    std::fs::write(&notes, "mine\n").unwrap();
    press_on(&view, true, cx);
    assert_eq!(question(cx).as_deref(), Some("Finish #5?"));
    assert_eq!(yes_says(cx).as_deref(), Some("Finish and lose them"));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(notes.exists() && cx.update(|_, cx| !view.read(cx).is_removing(pay)));

    change(&view, cx, |ws, window, cx| ws.choose(Place::here(&at.shop, pay), window, cx));
    draw(cx);
    change(&view, cx, |ws, window, cx| ws.write_commit(&WriteCommit, window, cx));
    draw(cx);
    cx.simulate_input("Not done");
    cx.run_until_parked();
    let written = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).has_draft(pay))
    };
    assert!(written(cx));

    std::fs::remove_file(&notes).unwrap();
    let merged = cx.update(|_, cx| view.read(cx).work_at((0, 1)).pull.cloned().unwrap());
    change(&view, cx, |ws, window, cx| ws.finish_pull(pay, "pay", &merged, window, cx));
    // `main` was brought up to date for the question already.
    until_says(&view, &[say("Finished #5", "main is up to date")], cx);
    assert!(!Path::new(pay).exists() && Path::new(&at.shop).join("pay.txt").exists());
    assert_eq!(git(&at.shop, &["branch", "--list", "pay"]), "");
    cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 1));
    assert!(!written(cx));

    press_on(&view, true, cx);
    until(&view, cx, |ws, _| ws.projects.built[0].checkouts.len() == 2 && ws.tabs.count() == 2);
    assert_eq!((head(pay), git(pay, &["branch", "--show-current"])), (tip, "pay".to_owned()));
    // What was written for the next commit there is too.
    assert!(written(cx));
}

/// Another program has a file of the worktree open: nothing of it goes, its tab can be reopened, and
/// "Try again" finishes it once the file is free.
#[cfg(windows)]
#[gpui::test]
fn a_worktree_in_use_stays_whole_until_finish_is_tried_again(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["pay"], cx);
    let pay = &at.beside[0];
    at.take_in("pay");
    at.pull("pay", &head(pay), "MERGED", None);
    until(&view, cx, |ws, _| ws.work_at((0, 1)).pull.is_some());
    let before = files_in(pay);
    // Others may read it, not take it away.
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(format!("{pay}/pay.txt"));
    let held = held.unwrap();
    let merged = cx.update(|_, cx| view.read(cx).work_at((0, 1)).pull.cloned().unwrap());
    change(&view, cx, |ws, window, cx| ws.finish_pull(pay, "pay", &merged, window, cx));
    let stays = say("pay", "A program still uses the folder");
    until(&view, cx, |ws, _| ws.messages().contains(&stays));
    assert_eq!(files_in(pay), before);
    cx.update(|_, cx| assert!(view.read(cx).tabs.has_closed()));
    assert!(git(&at.shop, &["branch", "--list", "pay"]).ends_with("pay"));

    drop(held);
    press_on(&view, true, cx);
    until(&view, cx, |ws, _| ws.messages().iter().any(|(title, _)| title == "Finished #5"));
    assert!(!Path::new(pay).exists());
}

/// The names of what is in `folder`.
#[cfg(windows)]
fn files_in(folder: &str) -> Vec<std::ffi::OsString> {
    let entries = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    names
}

/// Without a worktree the project's own folder goes back to `main`; what is not committed comes along.
#[gpui::test]
fn the_project_s_own_folder_goes_back_to_main(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, _, other] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let tip = head(shop);
    let world =
        Shop { shop: shop.clone(), other: other.clone(), beside: Vec::new(), hub: hub.clone() };
    world.pull("login", &tip, "OPEN", None);
    let (view, cx) = in_front(shop, cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    assert_eq!(seen(&view, cx)[0], "#5 Open");
    assert!(cx.debug_bounds("button:pull-done").is_none());
    world.take_in("login");
    world.pull("login", &tip, "MERGED", None);
    click("git-fetch", cx);
    assert_eq!(seen(&view, cx)[0], "#5 Merged");
    std::fs::write(Path::new(shop).join("notes.txt"), "mine\n").unwrap();
    let on = || git(shop, &["branch", "--show-current"]);
    click("button:pull-done", cx);
    until_says(&view, &[say("Finished #5", "Back on main, with 1 new commit")], cx);
    assert_eq!((on().as_str(), git(shop, &["branch", "--list", "login"]).as_str()), ("main", ""));
    let has = |name: &str| Path::new(shop).join(name).exists();
    assert!(has("b.txt") && has("notes.txt"));
    press_on(&view, true, cx);
    until(&view, cx, |_, _| on() == "login");
    assert_eq!(head(shop), tip);
    assert!(has("notes.txt"));
}

/// WHEN the project's folder got another name after "Finish" or an update THEN Undo finds it there.
#[gpui::test]
fn what_happened_before_a_rename_can_be_undone_after_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, _, other] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let tip = head(shop);
    let world = Shop { shop: shop.clone(), other: other.clone(), beside: Vec::new(), hub };
    world.take_in("login");
    world.pull("login", &tip, "MERGED", None);
    let (view, cx) = in_front(shop, cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    seen(&view, cx);
    click("button:pull-done", cx);
    until(&view, cx, |ws, _| ws.messages().iter().any(|(title, _)| title == "Finished #5"));

    let store = Path::new(shop).with_file_name("store").to_string_lossy().into_owned();
    rename(&view, shop, "store", cx);
    press_on(&view, true, cx);
    until(&view, cx, |_, _| git(&store, &["branch", "--show-current"]) == "login");
    assert_eq!(head(&store), tip);
    assert!(!Path::new(shop).exists());

    // A worktree beside it that followed `main`.
    let fix = Path::new(shop).with_file_name("store.worktrees").join("fix");
    let fix = fix.to_string_lossy().into_owned();
    git(&store, &["worktree", "add", "-q", "-b", "fix", &fix, "main"]);
    let before = head(&fix);
    world.main_gets(|other| commit(other, "a.txt", "theirs\n", "Theirs"));
    change(&view, cx, |ws, _, cx| ws.project_changed(&store, cx));
    until(&view, cx, |ws, _| ws.projects.built[0].checkouts.len() == 2);
    change(&view, cx, |ws, window, cx| ws.update_checkout(&fix, window, cx));
    until(&view, cx, |ws, _| ws.messages().iter().any(|(title, _)| title == "fix"));
    assert_ne!(head(&fix), before, "{:?}", messages(&view, cx));
    rename(&view, &store, "shop", cx);
    press_on(&view, true, cx);
    let back = Path::new(shop).with_file_name("shop.worktrees").join("fix");
    until(&view, cx, |_, _| head(&back.to_string_lossy()) == before);
}

/// The folder of the project on `folder` gets the name `name`. What was said before is the last message
/// again.
fn rename(view: &Entity<Workspace>, folder: &str, name: &str, cx: &mut VisualTestContext) {
    let wish = Wish { folder: folder.to_owned(), name: name.to_owned(), ..Wish::default() };
    change(view, cx, |ws, window, cx| ws.rename_folder(wish, None, window, cx));
    let asks = |ws: &Workspace, cx: &App| ws.overlay.read(cx).dialog_count() > 0;
    until(view, cx, asks);
    cx.simulate_keystrokes("enter");
    let renamed = format!("Renamed to {name}");
    until(view, cx, |ws, _| ws.messages().iter().any(|(title, _)| *title == renamed));
    change(view, cx, |ws, _, cx| ws.take_message(ws.last_message().unwrap(), cx));
}

/// An agent went on there after "Finish": its files stay as they are under it, and once it is done
/// another try brings the branch back.
#[gpui::test]
fn undoing_a_finish_leaves_an_agent_at_work_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, _, other] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let world = Shop { shop: shop.clone(), other: other.clone(), beside: Vec::new(), hub };
    world.take_in("login");
    world.pull("login", &head(shop), "MERGED", None);
    let (view, cx) = in_front(shop, cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    seen(&view, cx);
    click("button:pull-done", cx);
    until(&view, cx, |ws, _| ws.messages().iter().any(|(title, _)| title == "Finished #5"));
    let pane = cx.update(|_, cx| *view.read(cx).panes.keys().next().unwrap());
    set_status(&view, pane, Status::Working, cx);
    press_on(&view, true, cx);
    until(&view, cx, |ws, _| ws.messages().iter().any(|(title, _)| title == "Not undone"));
    assert_eq!(git(shop, &["branch", "--show-current"]), "main");
    set_status(&view, pane, Status::Idle, cx);
    press_on(&view, true, cx);
    until(&view, cx, |_, _| git(shop, &["branch", "--show-current"]) == "login");
}

/// "main has new commits" and "Conflicts with main" lead on: what is new comes in and goes out with it,
/// and a clash is there to be resolved.
#[gpui::test]
fn a_pull_request_takes_in_what_is_new_in_its_base(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, far, other] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let world =
        Shop { shop: shop.clone(), other: other.clone(), beside: Vec::new(), hub: hub.clone() };
    let waits = |state: &str| {
        let mut open = pull(5, "login", &head(shop));
        open["mergeStateStatus"] = json!(state);
        hub.lock().unwrap().pull = Some(open);
    };
    world.main_gets(|other| commit(other, "c.txt", "c\n", "Theirs"));
    waits("BEHIND");
    let (view, cx) = in_front(shop, cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    assert_eq!(seen(&view, cx)[0], "#5 Open");
    click("button:pull-update", cx);
    assert_eq!(said(&view, cx).as_deref(), Some("Up to date with main"));
    assert!(Path::new(shop).join("c.txt").exists());
    assert_eq!(git(far, &["rev-parse", "login"]), head(shop), "it was not pushed");

    world.main_gets(|other| commit(other, "b.txt", "theirs\n", "Another b"));
    waits("DIRTY");
    click("git-fetch", cx);
    click("button:pull-update", cx);
    assert!(says(&view, cx).contains(&"Conflicts 1".to_owned()), "{:?}", says(&view, cx));
    assert!(cx.debug_bounds("button:git-abort").is_some(), "the bar over them does not show");
}

/// `main` moved on: one message says who can follow. They do, one whose agent works once that rests,
/// and one that would clash stays as it is. One Undo takes all of it back.
#[gpui::test]
fn the_worktrees_follow_main(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["cart", "list", "pay"], cx);
    let [cart, list, pay] = at.beside.as_slice() else { unreachable!() };
    commit(list, "a.txt", "mine\n", "Mine");
    until(&view, cx, |ws, _| ws.updates_from((0, 1)).is_some());
    assert_eq!(messages(&view, cx), Said::new());
    let before = [cart, list, pay].map(|folder| head(folder));
    commit(&at.shop, "a.txt", "theirs\n", "Theirs");
    until_says(&view, &[say("main moved on", "2 worktrees can follow")], cx);

    // An agent works in the last one.
    set_status(&view, 4, Status::Working, cx);
    press_on(&view, true, cx);
    let line = "\u{201c}list\u{201d} would clash in a.txt \u{b7} 1 waits for its agent";
    until_says(&view, &[say("1 of 3 follow main", line)], cx);
    let text = |folder: &str| std::fs::read_to_string(Path::new(folder).join("a.txt")).unwrap();
    assert_eq!([cart, list, pay].map(|at| text(at)), ["theirs\n", "mine\n", "a\n"]);

    set_status(&view, 4, Status::Idle, cx);
    until(&view, cx, |_, _| text(pay) == "theirs\n");
    until(&view, cx, |ws, _| ws.messages().len() == 2);
    assert_eq!(messages(&view, cx)[1], say("pay", "Up to date with main"));
    // Nothing is told twice.
    change(&view, cx, |ws, _, cx| ws.look_at_work_anew(cx));
    assert_eq!(messages(&view, cx).len(), 2);
    press_on(&view, true, cx);
    until(&view, cx, |ws, _| ![cart, pay].into_iter().any(|folder| ws.is_removing(folder)));
    assert_eq!([cart, list, pay].map(|folder| head(folder)), before);
    assert_eq!([cart, pay].map(|folder| git(folder, &["status", "--porcelain"])), ["", ""]);
}

/// WHEN a worktree whose agent worked has by then a file that git ignores where `main` brings one THEN
/// the message names it, and the file is as it was.
#[gpui::test]
fn a_late_update_says_what_is_in_the_way(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["cart", "pay"], cx);
    let [_, pay] = at.beside.as_slice() else { unreachable!() };
    until(&view, cx, |ws, _| ws.updates_from((0, 1)).is_some());
    commit(&at.shop, "a.txt", "theirs\n", "Theirs");
    std::fs::create_dir(Path::new(&at.shop).join("target")).unwrap();
    std::fs::write(Path::new(&at.shop).join("target/keys.txt"), "main's\n").unwrap();
    git(&at.shop, &["add", "-f", "target/keys.txt"]);
    git(&at.shop, &["commit", "-qm", "Keys"]);
    until_says(&view, &[say("main moved on", "2 worktrees can follow")], cx);
    set_status(&view, 3, Status::Working, cx);
    press_on(&view, true, cx);
    until_says(&view, &[say("1 of 2 follow main", "1 waits for its agent")], cx);
    // Its agent makes one of its own.
    let keys = Path::new(pay).join("target/keys.txt");
    std::fs::create_dir(keys.parent().unwrap()).unwrap();
    std::fs::write(&keys, "my own\n").unwrap();
    let before = head(pay);
    set_status(&view, 3, Status::Idle, cx);
    let line = "Not updated. target/keys.txt is in the way";
    until_says(&view, &[say("pay", line)], cx);
    assert_eq!(std::fs::read_to_string(&keys).unwrap(), "my own\n");
    assert_eq!(head(pay), before);
}

/// One worktree is updated from its menu; the one that would clash can be merged there and resolved,
/// by an agent that starts for it where none runs.
#[gpui::test]
fn one_worktree_is_updated_on_its_own(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["cart", "list"], cx);
    let [cart, list] = at.beside.as_slice() else { unreachable!() };
    commit(list, "a.txt", "mine\n", "Mine");
    // Nobody fetched that yet: it asks the remote first.
    at.main_gets(|other| commit(other, "a.txt", "theirs\n", "Theirs"));
    change(&view, cx, |ws, window, cx| ws.update_checkout(cart, window, cx));
    until_says(&view, &[say("cart", "Up to date with main")], cx);
    assert!(git(cart, &["log", "--format=%s", "-3"]).contains("Theirs"));
    change(&view, cx, |ws, window, cx| ws.update_checkout(list, window, cx));
    until(&view, cx, |ws, _| ws.messages().len() == 2);
    assert_eq!(messages(&view, cx)[1], say("list", "Would clash with main in a.txt"));
    assert_eq!(git(list, &["status", "--porcelain"]), "", "it is as it was");
    press_on(&view, true, cx);
    assert!(says(&view, cx).contains(&"Conflicts 1".to_owned()), "{:?}", says(&view, cx));
    cx.update(|_, cx| assert_eq!(view.read(cx).chosen_spot(), Some((0, 2))));
    // Nobody is there to be asked: an agent is started, and told once it is at its prompt.
    let claude = trunkr_core::agents::find("claude").unwrap();
    let looked_at = Some(trunkr_ui::mono_ms());
    let found = vec![(claude, "echo claude")];
    cx.update(|_, cx| cx.set_global(crate::agents::Agents { found, looked_at }));
    change(&view, cx, |_, _, cx| cx.notify());
    click("button:git-ask-agent", cx);
    let (told, at) = change(&view, cx, |ws, _, _| {
        let lines: Vec<String> = ws.briefs.iter().map(|brief| brief.line.clone()).collect();
        (lines, ws.panes[&ws.active].cwd.clone())
    });
    assert_eq!(told, ["Resolve the merge conflicts in: a.txt. Do not commit."]);
    assert_eq!(at, PathBuf::from(list));
    change(&view, cx, |ws, window, cx| ws.close_pane(ws.active, window, cx));
}

/// Two worktrees change the same line: both rows are marked, a click shows both changes, and each
/// agent hears of the other one.
#[gpui::test]
fn worktrees_that_change_the_same_lines_say_so(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["cart", "pay"], cx);
    let [cart, pay] = at.beside.as_slice() else { unreachable!() };
    for (folder, text) in [(cart, "mine\n"), (pay, "yours\n")] {
        std::fs::write(Path::new(folder).join("a.txt"), text).unwrap();
    }
    let clash = |ws: &Workspace, row| ws.clashes_of((0, row)).len();
    until(&view, cx, |ws, _| clash(ws, 1) == 1 && clash(ws, 2) == 1 && clash(ws, 0) == 0);
    let marks = [cart, pay].map(|folder| &*format!("row-clash-shop-{folder}").leak());
    assert!(marks.into_iter().all(|mark| cx.debug_bounds(mark).is_some()));
    let words = cx.update(|_, cx| view.read(cx).clash_words((0, 1)));
    assert_eq!(words, ["Clashes with \u{201c}pay\u{201d}", "a.txt, line 1"]);

    (2..=3).for_each(|pane| waits_in(&view, pane, cx));
    click(marks[0], cx);
    let texts = shown(cx);
    for text in ["Both change the same lines", "a.txt", "mine", "yours", "Tell both agents"] {
        assert!(texts.iter().any(|line| line == text), "{text}: {texts:?}");
    }
    click("button:clash-tell", cx);
    let told = [2, 3].map(|pane| got_in(&view, pane, cx));
    for (told, with) in told.iter().zip(["pay", "cart"]) {
        let first = format!("Another agent works on this repository in the worktree \"{with}\" (");
        assert!(told.starts_with(&first), "{told}");
        assert!(told.contains("a.txt: your line 1, its line 1") && told.ends_with('\n'), "{told}");
    }
    assert_eq!(messages(&view, cx), [say("Both agents were told", "cart")]);

    // Once one of them has it otherwise, the marks go.
    std::fs::write(Path::new(pay).join("a.txt"), "a\n").unwrap();
    until(&view, cx, |ws, _| clash(ws, 1) == 0 && clash(ws, 2) == 0);
}

/// "Clean up worktrees…" ticks what is merged and has nothing to lose, frees what a build makes again
/// where the user says so, and Undo brings the worktree back.
#[gpui::test]
fn the_worktrees_are_cleaned_up(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["cart", "done", "pay"], cx);
    let [cart, done, pay] = at.beside.as_slice() else { unreachable!() };
    std::fs::write(Path::new(cart).join("a.txt"), "typed\n").unwrap();
    git(&at.shop, &["merge", "-q", "--squash", "done"]);
    git(&at.shop, &["commit", "-qm", "done (#4)"]);
    for folder in [pay, done] {
        std::fs::create_dir(Path::new(folder).join("target")).unwrap();
        std::fs::write(Path::new(folder).join("target/app.bin"), vec![0; 2048]).unwrap();
    }
    change(&view, cx, |ws, window, cx| ws.clean_up_worktrees("shop", window, cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    let texts = shown(cx);
    let has = |text: &str| texts.iter().any(|line| line.contains(text));
    assert!(has("Merged") && has("Pushed") && has("Goes with its worktree"), "{texts:?}");
    assert!(has("Remove 1 and free 2"), "{texts:?}");
    let row = |name: &str| {
        let rows = ["cart", "done", "pay"];
        rows.iter().position(|it| *it == name).unwrap() + 1
    };
    click(format!("clean-out-{}-0", row("pay")).leak(), cx);
    click("button:clean-go", cx);
    until(&view, cx, |ws, _| !ws.messages().is_empty());
    let (title, line) = messages(&view, cx).remove(0);
    assert!(title == "Removed done" && line.ends_with("free again"), "{title}: {line}");
    assert!(!Path::new(done).exists() && !Path::new(pay).join("target").exists());
    assert!(Path::new(pay).join("pay.txt").exists() && Path::new(cart).exists());
    press_on(&view, true, cx);
    until(&view, cx, |ws, _| ws.projects.built[0].checkouts.len() == 4 && ws.tabs.count() == 4);
    assert!(Path::new(done).join("done.txt").exists());

    // One with an open pull request is left alone, and what would be lost is asked about first.
    at.pull("done", &head(done), "OPEN", None);
    until(&view, cx, |ws, _| (1..4).any(|row| ws.work_at((0, row)).pull.is_some()));
    change(&view, cx, |ws, window, cx| ws.clean_up_worktrees("shop", window, cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    let texts = shown(cx);
    assert!(texts.iter().any(|line| line.contains("Nothing ticked")), "{texts:?}");
    click(format!("clean-row-{}", row("cart")).leak(), cx);
    click("button:clean-go", cx);
    assert_eq!(yes_says(cx).as_deref(), Some("Remove and lose them"));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(Path::new(cart).exists());
}

/// Folded, its rows ask GitHub nothing. The card that cleans up does, as an open pull request is why a
/// worktree stays.
#[gpui::test]
fn cleaning_up_a_folded_project_knows_its_pull_requests(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["pay"], cx);
    change(&view, cx, |ws, _, cx| ws.fold_project("shop", cx));
    at.pull("pay", &head(&at.beside[0]), "OPEN", None);
    change(&view, cx, |ws, window, cx| ws.clean_up_worktrees("shop", window, cx));
    until(&view, cx, |ws, _| ws.work_at((0, 1)).pull.is_some());
    cx.executor().advance_clock(Duration::from_secs(1));
    let texts = shown(cx);
    assert!(texts.iter().any(|line| line.contains("#5 open")), "{texts:?}");
}

/// The checks of a pull request end while nobody looks at it: one message, and what failed goes to the
/// agent with a click.
#[gpui::test]
fn the_end_of_checks_is_told_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (at, view, cx) = with_worktrees(&dir, &["pay"], cx);
    let tip = head(&at.beside[0]);
    let is = |ws: &Workspace, mark| ws.work_at((0, 1)).pull.is_some_and(|it| it.mark() == mark);
    let runs = |view: &Entity<Workspace>, cx: &mut VisualTestContext| {
        at.pull("pay", &tip, "OPEN", Some("PENDING"));
        until(view, cx, |ws, _| is(ws, trunkr_git::pulls::Mark::Runs));
    };
    at.pull("pay", &tip, "OPEN", Some("SUCCESS"));
    until(&view, cx, |ws, _| is(ws, trunkr_git::pulls::Mark::Passed));
    assert_eq!(messages(&view, cx), Said::new(), "they had passed before anybody looked");
    runs(&view, cx);
    at.pull("pay", &tip, "OPEN", Some("SUCCESS"));
    until_says(&view, &[say("Checks passed on #5", "Add b")], cx);

    waits_in(&view, 2, cx);
    runs(&view, cx);
    at.pull("pay", &tip, "OPEN", Some("FAILURE"));
    {
        let mut hub = at.hub.lock().unwrap();
        hub.pull.as_mut().unwrap()["statusCheckRollup"] =
            json!([check("lint", "SUCCESS", 1), check("test", "FAILURE", 2)]);
        hub.log = "test\tRun\t2026-12-25T10:00:01.0000000Z assertion failed: 1 == 2\n".into();
    }
    until(&view, cx, |ws, _| ws.messages().len() == 2);
    assert_eq!(messages(&view, cx)[1], say("1 failed on #5", "test"));
    press_on(&view, true, cx);
    let got = got_in(&view, 2, cx);
    assert!(got.starts_with("1 check failed on pull request #5 (branch pay)."), "{got}");
    assert!(got.contains("> assertion failed: 1 == 2"), "{got}");
}
