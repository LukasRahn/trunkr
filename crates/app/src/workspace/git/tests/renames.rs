//! A repository that goes by another name at GitHub now: from the message over the line in the tab
//! Git to the address here, and back. A real git, whose remote nobody ever asks, and a gh of the
//! test's own.

use std::time::Duration;

use super::*;
use crate::git_panel::use_gh;

const OLD: &str = "https://github.com/jane/shop.git";
const NEW: &str = "https://github.com/jane/store.git";

/// `shop` with its address at GitHub, which calls it "store" whatever it is asked for, and how
/// often that was asked.
fn at_github(shop: &str, cx: &mut TestAppContext) -> Arc<Mutex<usize>> {
    real_repository(shop, &[("a.txt", "a\n")], cx);
    git(shop, &["remote", "add", "origin", OLD]);
    let mut store = TrustStore::open(None, Platform::current());
    store.trust(shop);
    let run = |call: &Call| match call.args.iter().any(|arg| ["fetch", "push"].contains(arg)) {
        true => Err(Failed::Broken),
        false => run_git(call),
    };
    let asked: Arc<Mutex<usize>> = Arc::default();
    let count = asked.clone();
    let answer = move |call: &Call| {
        let stdout = match call.args[..2] {
            ["repo", "view"] => {
                *count.lock().unwrap() += 1;
                json!({
                    "nameWithOwner": "jane/store", "defaultBranchRef": {"name": "main"},
                    "isArchived": false, "squashMergeAllowed": true, "mergeCommitAllowed": true,
                    "rebaseMergeAllowed": false, "viewerPermission": "ADMIN",
                })
                .to_string()
            }
            ["pr", "list"] => "[]".into(),
            _ => String::new(),
        };
        Ok(Output { stdout, ..Output::default() })
    };
    cx.update(|cx| {
        use_git(Git::new(Box::new(run), store), cx);
        use_gh(Box::new(answer), cx);
    });
    asked
}

/// The tab Git of `shop`, in a window the user is in.
fn in_front<'a>(
    shop: &String,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (view, cx) = tabs_in(&[shop], cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (view, cx)
}

fn wait(seconds: u64, cx: &mut VisualTestContext) {
    for _ in 0..seconds {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    draw(cx);
}

fn address(shop: &str) -> String {
    git(shop, &["config", "remote.origin.url"])
}

fn messages(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    draw(cx);
    let all = cx.update(|_, cx| view.read(cx).messages());
    all.into_iter().map(|(title, line)| format!("{title}: {line}")).collect()
}

/// The button of the newest message.
fn press_message(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
    press_button("action", view, cx);
}

/// Its other one, which leaves the folder's name alone.
fn only_the_address(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
    press_button("or", view, cx);
}

fn press_button(which: &str, view: &Entity<Workspace>, cx: &mut VisualTestContext) {
    // A click right after another one is not for what came up under it.
    std::thread::sleep(trunkr_ui::GUARD);
    crate::workspace::messages::tests::a_moment(cx);
    let id = cx.update(|_, cx| view.read(cx).last_message()).expect("a message");
    click(format!("button:message-{which}-{id}").leak(), cx);
}

fn has_line(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.debug_bounds("git-renamed").is_some()
}

const TOLD: &str = "shop: Now called store on GitHub";

/// GitHub is asked once a project is in front for a while, the message says what it is called now,
/// its button changes the address here, and Undo puts the old one back, which the tab says on.
#[gpui::test]
fn the_address_follows_a_repository_s_new_name_and_goes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    let asked = at_github(shop, cx);
    let (view, cx) = in_front(shop, cx);
    wait(15, cx);
    assert_eq!((*asked.lock().unwrap(), messages(&view, cx).len()), (0, 0), "too soon");
    assert!(!has_line(cx));
    wait(15, cx);
    assert_eq!((*asked.lock().unwrap(), messages(&view, cx)), (1, vec![TOLD.to_owned()]));
    assert!(has_line(cx));
    assert_eq!(address(shop), OLD, "before the user said so");

    only_the_address(&view, cx);
    assert_eq!(address(shop), NEW);
    assert_eq!(messages(&view, cx), ["shop: Address changed"]);
    assert!(!has_line(cx));

    press_message(&view, cx);
    assert_eq!(address(shop), OLD);
    assert!(has_line(cx));
    assert_eq!(messages(&view, cx), Vec::<String>::new(), "they know");

    // The line has one button: it asks, as the folder could get the name too.
    click("git-renamed-follow", cx);
    std::thread::sleep(trunkr_ui::GUARD);
    draw(cx);
    click("button:dialog-choice-1", cx);
    assert_eq!((address(shop).as_str(), has_line(cx)), (NEW, false));
    wait(60, cx);
    assert_eq!(*asked.lock().unwrap(), 1, "once a day");
}

/// The folder is called as the repository was, so it can get the new name too: one question, and then it
/// has it with the address, and Undo brings both back.
#[gpui::test]
fn the_folder_follows_too_and_goes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    let store = Path::new(shop).with_file_name("store").to_string_lossy().into_owned();
    at_github(shop, cx);
    let (view, cx) = in_front(shop, cx);
    wait(30, cx);
    press_message(&view, cx);
    draw(cx);
    let lines = shown(cx);
    assert!(lines.iter().any(|line| line == "github.com/jane/store"), "{lines:?}");
    cx.simulate_keystrokes("enter");
    wait(1, cx);
    assert!(!Path::new(shop).exists());
    assert_eq!(address(&store), NEW);
    assert_eq!(messages(&view, cx), ["Renamed to store: Folder and address went along"]);
    assert!(!has_line(cx));
    let folder = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).projects.built[0].folder.clone())
    };
    assert_eq!(folder(cx), store);

    press_message(&view, cx);
    wait(1, cx);
    assert_eq!((address(shop).as_str(), folder(cx)), (OLD, shop.clone()));
    assert!(!Path::new(&store).exists());
    assert!(has_line(cx), "it is still called so there");
    assert_eq!(messages(&view, cx), Vec::<String>::new());
}

/// Where the folder cannot have the name, as another one does, the address alone is offered.
#[gpui::test]
fn a_name_that_is_taken_is_offered_for_the_address_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop, _store] = &folders(&dir, ["shop", "store"]);
    at_github(shop, cx);
    let (view, cx) = in_front(shop, cx);
    wait(30, cx);
    assert_eq!(messages(&view, cx), [TOLD]);
    assert!(shown(cx).iter().any(|line| line == "Change the address"));
    press_message(&view, cx);
    assert_eq!((address(shop).as_str(), Path::new(shop).is_dir()), (NEW, true));
}

/// The × of the message leaves the line in the tab Git, also after the next start; the × of the
/// line is for good.
#[gpui::test]
fn a_new_name_is_put_away_and_never_told_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    at_github(shop, cx);
    let (view, cx) = in_front(shop, cx);
    wait(30, cx);
    assert_eq!(messages(&view, cx), [TOLD]);
    click("message-close-0", cx);
    assert_eq!(messages(&view, cx), Vec::<String>::new());
    assert!(has_line(cx));

    // As the next start has it: what was told in this run is not known, what is kept is.
    let hear = |cx: &mut VisualTestContext| {
        change(&view, cx, |ws, _, cx| ws.hear_names_anew(cx));
        wait(60, cx);
    };
    hear(cx);
    assert_eq!(messages(&view, cx), Vec::<String>::new());
    assert!(has_line(cx));

    click("button:git-renamed-never", cx);
    assert!(!has_line(cx));
    hear(cx);
    assert_eq!((messages(&view, cx).len(), has_line(cx)), (0, false));
    assert_eq!(address(shop), OLD);
}

/// Somebody else changed the address before the button was pressed: nothing is written over it, and
/// the line goes with the next look.
#[gpui::test]
fn an_address_that_changed_meanwhile_stays(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    at_github(shop, cx);
    let (view, cx) = in_front(shop, cx);
    wait(30, cx);
    let other = "https://example.com/mine/shop.git";
    git(shop, &["remote", "set-url", "origin", other]);
    only_the_address(&view, cx);
    assert_eq!(address(shop), other);
    assert!(messages(&view, cx).iter().all(|said| !said.contains("Address changed")));
}
