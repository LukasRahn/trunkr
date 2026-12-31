//! A folder that was renamed or moved outside of the window, on a real disk: found by its number, and never
//! followed before the user says so.

use super::*;

#[test]
fn the_folder_that_was_renamed_may_be_one_above() {
    let pair = |from: &str, to: &str| Some((from.to_owned(), to.to_owned()));
    assert_eq!(went_with("/code/shop", "/dev/shop"), pair("/code", "/dev"));
    assert_eq!(went_with("/a/code/web/shop", "/a/dev/web/shop"), pair("/a/code", "/a/dev"));
    assert_eq!(went_with("/code/shop", "/code/store"), None);
    assert_eq!(went_with("/code/shop", "/dev/store"), None);
}

/// By the numbers of Windows' own disks.
#[cfg(windows)]
mod on_disk {
    use std::fs;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::super::super::clone::tests::{draw, title, until};
    use super::super::super::found_folder;
    use super::super::super::rename_folder::tests::{
        is_linked, open, press_message, project, said,
    };
    use super::super::super::tests::{change, folders, shown, tab, window_in};
    use super::*;
    use crate::workspace::git::service;

    type Cx = VisualTestContext;

    fn number(folder: &str) -> String {
        FolderId::of(Path::new(folder)).expect("a disk with numbers").to_text()
    }

    /// Waits until the project `at` has moved, by its row.
    fn has_moved(view: &Entity<Workspace>, at: usize, cx: &mut Cx) {
        until(view, cx, |ws| ws.trouble((at, 0)) == Some(Trouble::Moved));
    }

    fn folder_of(view: &Entity<Workspace>, at: usize, cx: &mut Cx) -> String {
        cx.update(|_, cx| view.read(cx).projects.built[at].folder.clone())
    }

    /// Its number is kept in the data folder. After the folder was renamed the row says where it is, and
    /// nothing follows by itself. "Follow" brings the conversations along, and the trust the user gave this
    /// folder: git goes on in it, and finds the worktree that stayed where it was.
    #[gpui::test]
    fn a_folder_that_was_renamed_elsewhere_is_followed(cx: &mut TestAppContext) {
        let (view, cx, shop) = open(cx);
        let (old, new) = (shop.at("shop"), shop.at("store"));
        let kept = || Marks::parse(&fs::read_to_string(shop.data.join(FILE)).unwrap_or_default());
        let key = listing_key(&old, WINDOWS);
        until(&view, cx, |_| kept().get(&key).is_some_and(|mark| mark.trusted));
        assert_eq!(kept().get(&key).unwrap().number, number(&old));
        fs::rename(&old, &new).unwrap();
        // As a start reads it.
        change(&view, cx, |ws, _, cx| ws.projects.whereabouts = Whereabouts::load(cx));
        has_moved(&view, 0, cx);
        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_secs(20));
            cx.run_until_parked();
        }
        draw(cx);
        assert_eq!(folder_of(&view, 0, cx), old, "never by itself");
        assert_eq!(said(&view, cx), Vec::<String>::new());
        let trusted = |folder: &str, cx: &mut Cx| cx.update(|_, cx| service(cx).is_trusted(folder));
        assert!(!trusted(&new, cx));
        let says = cx.update(|_, cx| view.read(cx).went_says(0));
        assert_eq!(says, Some(format!("Now in {}", shown_folder(&new))));

        let id = cx.update(|_, cx| view.read(cx).projects.built[0].id.clone());
        change(&view, cx, |ws, window, cx| ws.follow_project(&id, window, cx));
        until(&view, cx, |ws| ws.projects.built[0].folder == new && ws.projects.coming == 0);
        assert!(trusted(&new, cx), "it is the folder they vouched for");
        assert_eq!(project(&view, cx).0, "store", "it was called as its folder is");
        let fix = shop.at("shop.worktrees/fix");
        let main = trunkr_git::folder_move::linked_worktrees(Path::new(&new));
        assert!(main.iter().any(|it| it.whole && same_path(&it.folder, &fix, WINDOWS)));
        until(&view, cx, |ws| ws.projects.built[0].checkouts.len() == 2);
        assert_eq!(cx.update(|_, cx| view.read(cx).trouble((0, 0))), None);
        until(&view, cx, |_| {
            let marks = kept();
            marks.get(&listing_key(&new, WINDOWS)).is_some() && marks.get(&key).is_none()
        });
    }

    /// Under a message's button in the pane that could not start: both of its panes go on in the folder.
    /// A repository nobody vouched for is not trusted for it.
    #[gpui::test]
    fn a_pane_that_did_not_start_leads_there(cx: &mut TestAppContext) {
        let (view, cx, gone) = found_folder::tests::open(cx);
        let key = listing_key(&gone.old, WINDOWS);
        let mark = Mark { number: number(&gone.new), trusted: false };
        change(&view, cx, |ws, _, cx| {
            ws.projects.whereabouts.marks.note(&key, mark);
            for pane in [1, 2] {
                ws.shell_exited(pane, cx);
            }
            ws.look_at_project(&gone.old, true, cx);
        });
        has_moved(&view, 0, cx);
        draw(cx);
        let lines = shown(cx);
        assert!(lines.contains(&format!("Now in {}", shown_folder(&gone.new))), "{lines:?}");
        let first = cx.update(|_, cx| view.read(cx).starts_again(1));
        assert_eq!(first, Some("Follow"));
        change(&view, cx, |ws, window, cx| ws.start_again(1, window, cx));
        until(&view, cx, |ws| ws.is_live(1) && ws.is_live(2));
        assert_eq!(title(&view, cx), None);
        assert!(gone.of(&gone.new).join("one.jsonl").is_file() && !gone.of(&gone.old).exists());
        assert!(!cx.update(|_, cx| service(cx).is_trusted(&gone.new)));
        assert_eq!(gone.started().len(), 2);
    }

    /// The folder all of them lie in was renamed: after the first the others are one press away. One that
    /// went elsewhere is not among them.
    #[gpui::test]
    fn the_others_of_a_renamed_folder_are_offered(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [data, code] = folders(&dir, ["data", "code"]);
        let at = |path: &str| {
            let at = path.split('/').fold(dir.path().canonicalize().unwrap(), |at, it| at.join(it));
            at.to_string_lossy().trim_start_matches(r"\\?\").to_owned()
        };
        let names = ["a", "b", "c", "d"];
        for name in names {
            fs::create_dir(at(&format!("code/{name}"))).unwrap();
        }
        let entry = |name: &str| {
            json!({"id": name, "name": name, "rootCwd": at(&format!("code/{name}")),
                "grid": {"rows": 1, "cols": 1}})
        };
        let entries = json!(names.map(entry));
        let tabs = vec![tab(1, "1", &data, None)];
        let (view, cx) = window_in(Path::new(&data), entries, tabs, cx);
        until(&view, cx, |ws| {
            let own = &ws.projects.whereabouts;
            names
                .iter()
                .all(|name| own.mark(&listing_key(&at(&format!("code/{name}")), WINDOWS)).is_some())
        });
        fs::rename(at("code/d"), at("apart")).unwrap();
        fs::rename(&code, at("dev")).unwrap();
        (0..4).for_each(|project| has_moved(&view, project, cx));
        let says = |at: usize, cx: &mut Cx| cx.update(|_, cx| view.read(cx).went_says_shortly(at));
        assert_eq!(says(0, cx), Some(format!("Now in {}", shown_folder(&at("dev")))));
        assert_eq!(says(3, cx).as_deref(), Some("Now apart"));
        change(&view, cx, |ws, window, cx| ws.follow_project("a", window, cx));
        until(&view, cx, |ws| !ws.messages().is_empty());
        assert_eq!(folder_of(&view, 0, cx), at("dev/a"));
        assert_eq!(folder_of(&view, 1, cx), at("code/b"), "never by itself");
        let line = format!("2 more projects went there: Now in {}", shown_folder(&at("dev")));
        assert_eq!(said(&view, cx), [line]);
        press_message(&view, cx);
        until(&view, cx, |ws| {
            ws.projects.built[2].folder == at("dev/c") && ws.projects.coming == 0
        });
        assert_eq!(folder_of(&view, 1, cx), at("dev/b"));
        assert_eq!(folder_of(&view, 3, cx), at("code/d"));
        assert_eq!(said(&view, cx), Vec::<String>::new(), "that was all of them");
    }

    /// Thrown away, or another folder where it was seen last: nothing is followed to there.
    #[gpui::test]
    fn nothing_is_followed_to_another_folder(cx: &mut TestAppContext) {
        let (view, cx, shop) = open(cx);
        let (old, new) = (shop.at("shop"), shop.at("store"));
        let key = listing_key(&old, WINDOWS);
        until(&view, cx, |ws| ws.projects.whereabouts.mark(&key).is_some_and(|it| it.trusted));
        fs::rename(&old, &new).unwrap();
        has_moved(&view, 0, cx);
        fs::rename(&new, shop.at("market")).unwrap();
        fs::create_dir(&new).unwrap();
        let id = cx.update(|_, cx| view.read(cx).projects.built[0].id.clone());
        change(&view, cx, |ws, window, cx| ws.follow_project(&id, window, cx));
        until(&view, cx, |ws| ws.went_to(0) == Some(&*shop.at("market")));
        assert_eq!(folder_of(&view, 0, cx), old);
        assert!(!cx.update(|_, cx| service(cx).is_trusted(&new)));
        // It is where it was again: nothing was changed, and nothing is to be found.
        fs::rename(shop.at("market"), &old).unwrap();
        until(&view, cx, |ws| ws.trouble((0, 0)).is_none() && ws.went_to(0).is_none());
        is_linked(&shop, "shop");
    }

    /// A program that still ran wrote where the repository was: its number is kept until that is gone.
    #[test]
    fn what_a_program_leaves_behind_is_not_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        fs::create_dir(at("shop")).unwrap();
        let Seen::There(Some(mark)) = seek(&at("shop"), true, GitState::Repo, None) else {
            panic!("it is there")
        };
        assert!(mark.trusted);
        let same = Seen::There(Some(mark.clone()));
        assert_eq!(seek(&at("shop"), true, GitState::Unknown, Some(&mark)), same);
        fs::rename(at("shop"), at("store")).unwrap();
        fs::create_dir(at("shop")).unwrap();
        assert_eq!(seek(&at("shop"), true, GitState::Folder, Some(&mark)), Seen::There(None));
        fs::remove_dir(at("shop")).unwrap();
        let Seen::Elsewhere(now) = seek(&at("shop"), false, GitState::Unknown, Some(&mark)) else {
            panic!("it is found")
        };
        assert!(now.ends_with("store"), "{now}");
        // Another repository in its place is another one.
        fs::create_dir(at("shop")).unwrap();
        let other = seek(&at("shop"), true, GitState::Repo, Some(&mark));
        assert!(matches!(other, Seen::There(Some(new)) if new.number != mark.number));
        fs::remove_dir(at("shop")).unwrap();
        fs::remove_dir(at("store")).unwrap();
        assert_eq!(seek(&at("shop"), false, GitState::Unknown, Some(&mark)), Seen::Nowhere);
    }
}
