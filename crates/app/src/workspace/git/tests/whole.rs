//! Many files in one scroll: all a branch changed, looked through file by file, and what a commit
//! did, which can be taken back.

use super::*;

fn all_of(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    panel(view, cx, |panel, _| panel.all_of_says())
}

/// `shop` on the branch `feat` with one commit more than `main`, a change that is not committed and a
/// new file.
fn on_a_branch(shop: &str, cx: &mut TestAppContext) {
    real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n"), ("Cargo.lock", "1\n")], cx);
    git(shop, &["checkout", "-qb", "feat"]);
    commit(shop, "a.txt", "2\n", "Two");
    commit(shop, "Cargo.lock", "2\n", "Lock");
    std::fs::write(PathBuf::from(shop).join("b.txt"), "b\nc\n").unwrap();
    std::fs::write(PathBuf::from(shop).join("new.txt"), "n\n").unwrap();
}

fn write(shop: &str, name: &str, text: &str) {
    std::fs::write(PathBuf::from(shop).join(name), text).unwrap();
}

/// WHEN a branch has work of its own THEN a row says how much of it there is, and leads to all of it in
/// one scroll; a file is folded, looked at and left, and one that changes after that says so.
#[gpui::test]
fn all_of_a_branch_is_looked_through(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    on_a_branch(shop, cx);
    let (view, cx) = tabs_in(&[shop], cx);
    assert_eq!(all_of(&view, cx).as_deref(), Some("main: 4 files +4 -2, 0 seen, 0 since"));
    click("git-all-of-branch", cx);
    // What a tool wrote is folded.
    let lock = "# Cargo.lock folded";
    let [a, b, new] = ["# a.txt", "# b.txt", "# new.txt"];
    let [a_is, b_is]: [&[&str]; 2] = [&["@Line 1", "-a", "+2"], &["@Line 1", " b", "+c"]];
    let shown = |parts: &[&[&str]]| Some(parts.concat().iter().map(|&row| row.into()).collect());
    let all = shown(&[&[lock, a], a_is, &[b], b_is, &[new, "+n"]]);
    assert_eq!(diff(&view, cx), all);

    // Space: through with the one in view, and on to the next.
    cx.simulate_keystrokes("alt-right space");
    let a_seen = "# a.txt looked at folded";
    assert_eq!(diff(&view, cx), shown(&[&[lock, a_seen, b], b_is, &[new, "+n"]]));
    cx.simulate_keystrokes("space");
    let b_seen = "# b.txt looked at folded";
    assert_eq!(diff(&view, cx), shown(&[&[lock, a_seen, b_seen, new, "+n"]]));
    assert!(cx.debug_bounds("whole-seen").is_some());
    look_again(&view, cx);
    assert_eq!(all_of(&view, cx).as_deref(), Some("main: 4 files +4 -2, 2 seen, 0 since"));

    // Committed as it is, it is the same; an agent goes on in the other, and that is told.
    git(shop, &["commit", "-qam", "Three"]);
    look_again(&view, cx);
    assert_eq!(diff(&view, cx), shown(&[&[lock, a_seen, b_seen, new, "+n"]]));
    write(shop, "a.txt", "3\n");
    look_again(&view, cx);
    let since = "# a.txt changed since folded";
    assert_eq!(diff(&view, cx), shown(&[&[lock, since, b_seen, new, "+n"]]));
    assert_eq!(all_of(&view, cx).as_deref(), Some("main: 4 files +4 -2, 1 seen, 1 since"));
    // A press on its name opens it, one on its tick is a new look.
    click("whole-file-1", cx);
    let open = ["# a.txt changed since", "@Line 1", "-a", "+3"];
    assert_eq!(diff(&view, cx).unwrap()[1..5], open);
    click("whole-tick-1", cx);
    assert_eq!(diff(&view, cx).unwrap()[..3], [lock, a_seen, b_seen]);
    click("whole-tick-1", cx);
    assert_eq!(diff(&view, cx).unwrap()[..4], [lock, a, "@Line 1", "-a"]);

    // Taken back: the branch changes one file less.
    write(shop, "a.txt", "a\n");
    look_again(&view, cx);
    assert_eq!(diff(&view, cx).unwrap()[..2], [lock, b_seen]);
    // On the branch it began at there is nothing of its own, and nothing to show.
    git(shop, &["stash", "-qu"]);
    git(shop, &["checkout", "-q", "main"]);
    look_again(&view, cx);
    assert_eq!((all_of(&view, cx), diff(&view, cx)), (None, None));
    assert!(cx.debug_bounds("git-all-of-branch").is_none());
}

/// WHEN the app starts again THEN what was looked at still is.
#[gpui::test]
fn what_was_looked_at_stays_when_the_app_ends(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    on_a_branch(shop, cx);
    let data = tempfile::tempdir().unwrap();
    let (view, cx) = started(data.path(), shop, cx);
    click("git-all-of-branch", cx);
    click("whole-tick-1", cx);
    cx.executor().advance_clock(Duration::from_secs(5));
    draw(cx);
    assert_eq!(diff(&view, cx).unwrap()[1], "# a.txt looked at folded");
    drop(view);
    let (view, cx) = started(data.path(), shop, cx);
    assert_eq!(all_of(&view, cx).as_deref(), Some("main: 4 files +4 -2, 1 seen, 0 since"));
}

/// WHEN a line gets a note among all files THEN it stands under the line, is in that file's own diff
/// too, and the word that is looked for is found in a folded file as well.
#[gpui::test]
fn notes_and_finds_are_in_place_among_all_files(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    on_a_branch(shop, cx);
    let (view, cx) = tabs_in(&[shop], cx);
    draw(cx);
    click("git-all-of-branch", cx);
    // The lock file, a.txt, its heading, "-a" and "+2".
    assert_eq!(diff(&view, cx).unwrap()[4], "+2");
    let row = (0..12)
        .find(|n| cx.debug_bounds(Box::leak(format!("diff-gutter-{n}").into_boxed_str())).is_some())
        .expect("a line that takes a note");
    let second: &'static str = Box::leak(format!("diff-gutter-{}", row + 1).into_boxed_str());
    click(second, cx);
    cx.simulate_input("Say it in words");
    cx.simulate_keystrokes(ENTER);
    draw(cx);
    assert_eq!(notes(&view, cx), ["a.txt:1 Say it in words"]);
    let rows = diff(&view, cx).unwrap();
    let under = rows.iter().position(|row| row == "note Say it in words").expect("no note");
    assert_eq!(rows[under - 1], "+2");
    // It shows while its file does.
    click("whole-file-1", cx);
    assert!(!diff(&view, cx).unwrap().contains(&"note Say it in words".into()));
    // What is looked for opens the folded file that has it.
    super::finding::look_for("a", cx);
    assert!(diff(&view, cx).unwrap().contains(&"-a".into()));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!diff(&view, cx).unwrap().contains(&"-a".into()));
    // The list of notes leads there.
    click("button:notes-list", cx);
    click("menu-row-0", cx);
    assert!(cx.debug_bounds("diff-card").is_some(), "its card is open");
    cx.simulate_keystrokes("escape");
}

/// WHEN more lines around a change are asked for THEN they show, a few at a time, and stay while the file
/// changes elsewhere.
#[gpui::test]
fn more_lines_show_around_a_change(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    let text = |at: usize, says: &str| -> String {
        let line = |n: usize| if n == at { format!("{says}\n") } else { format!("line {n}\n") };
        (1..=60).map(line).collect()
    };
    real_repository(shop, &[("a.txt", &text(0, ""))], cx);
    write(shop, "a.txt", &text(40, "forty"));
    let (view, cx) = tabs_in(&[shop], cx);
    draw(cx);
    click("git-row-a.txt", cx);
    let ends = |cx: &mut VisualTestContext| {
        let rows = diff(&view, cx).unwrap();
        (rows[1].clone(), rows.last().unwrap().clone(), rows.len())
    };
    assert_eq!(ends(cx), (" line 37".into(), " line 43".into(), 9));
    click("diff-heading-0", cx);
    assert_eq!(ends(cx), (" line 17".into(), " line 43".into(), 29));
    click("diff-heading-0", cx);
    let rows = diff(&view, cx).unwrap();
    assert_eq!((rows[0].as_str(), rows[1].as_str(), rows.len()), ("@Line 1", " line 1", 45));
    click("diff-rest-0", cx);
    assert_eq!(diff(&view, cx).unwrap().last().unwrap(), " line 60");
    // It changes at another place, and what is open stays so.
    write(shop, "a.txt", &text(40, "FORTY"));
    look_again(&view, cx);
    let rows = diff(&view, cx).unwrap();
    assert_eq!((rows[1].as_str(), rows.last().unwrap().as_str()), (" line 1", " line 60"));
    assert!(rows.contains(&"+FORTY".into()));
}

/// WHEN a commit under "To push" is pressed THEN all it changed shows; its menu takes it back with a
/// commit of its own, which Undo takes away again.
#[gpui::test]
fn a_commit_to_push_opens_and_is_reverted(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    with_remote(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "main"]);
    commit(shop, "b.txt", "b\n", "Add b");
    commit(shop, "a.txt", "2\n", "Change a");
    let (view, cx) = tabs_in(&[shop], cx);
    assert_eq!(to_push(&view, cx), ["Change a", "Add b"]);
    click("git-to-push-1", cx);
    assert_eq!(diff(&view, cx), Some(vec!["# b.txt".into(), "+b".into()]));
    click("git-to-push-0", cx);
    assert_eq!(diff(&view, cx).unwrap()[0], "# a.txt");
    cx.simulate_keystrokes("escape");
    draw(cx);

    // Copy hash, a line, New branch here, Revert.
    let before = head(shop);
    let revert = |row: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(row).unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        draw(cx);
        click("menu-row-3", cx);
    };
    revert("git-to-push-1", cx);
    assert_eq!(said(&view, cx).as_deref(), Some("Reverted Add b"));
    assert!(!PathBuf::from(shop).join("b.txt").exists());
    assert_eq!(to_push(&view, cx)[0], "Revert \"Add b\"");
    // One Undo, which takes that commit back; its row has its own again afterwards.
    assert!(cx.debug_bounds("git-undo-commit").is_none());
    click("git-offer", cx);
    draw(cx);
    assert!(cx.debug_bounds("git-undo-commit").is_some());
    assert_eq!((head(shop), said(&view, cx)), (before.clone(), Some("The commit is back".into())));

    // It cannot be taken back over what changed since: the conflict is the changes' own.
    commit(shop, "a.txt", "3\n", "Change it again");
    look_again(&view, cx);
    revert("git-to-push-1", cx);
    assert_eq!(says(&view, cx), ["Conflicts 1", "a.txt"]);
    click("button:git-abort", cx);
    cx.simulate_keystrokes("tab enter");
    draw(cx);
    assert_eq!(git(shop, &["log", "-1", "--format=%s"]), "Change it again");
    // Under an agent at work it asks first.
    works_here(&view, shop, cx);
    revert("git-to-push-0", cx);
    assert_eq!(question(cx).as_deref(), Some("Revert this commit?"));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(git(shop, &["log", "-1", "--format=%s"]), "Change it again");
}

/// WHEN "Show all changes" is picked for a commit of the history THEN its files show as one, and a note
/// on one of its lines is the commit's.
#[gpui::test]
fn a_commit_of_the_history_shows_whole(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n"), ("b.txt", "b\n")], cx);
    write(shop, "a.txt", "2\n");
    write(shop, "b.txt", "3\n");
    git(shop, &["commit", "-qam", "Both"]);
    commit(shop, "a.txt", "4\n", "Later");
    let (view, cx) = tabs_in(&[shop], cx);
    draw(cx);
    click("git-part-history", cx);
    let row = cx.debug_bounds(of_commit("git-commit", shop, "HEAD^")).unwrap().center();
    cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    draw(cx);
    click("menu-row-0", cx);
    let rows = ["# a.txt", "@Line 1", "-a", "+2", "# b.txt", "@Line 1", "-b", "+3"];
    assert_eq!(diff(&view, cx), Some(rows.map(str::to_owned).to_vec()));
    // The first of all is compared with nothing.
    let row = cx.debug_bounds(of_commit("git-commit", shop, "HEAD~2")).unwrap().center();
    cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    draw(cx);
    click("menu-row-0", cx);
    assert_eq!(diff(&view, cx), Some(["# a.txt", "+a", "# b.txt", "+b"].map(str::to_owned).into()));
}

/// WHEN a branch brings many pictures along THEN the first of them show, and the others once somebody
/// asks for them; one that changes shows as it is now.
#[gpui::test]
fn many_pictures_wait_until_they_are_asked_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n")], cx);
    git(shop, &["checkout", "-qb", "feat"]);
    for n in 0..43 {
        super::finding::png(shop, &format!("{n:02}.png"), 4, 4);
    }
    git(shop, &["add", "-A"]);
    git(shop, &["commit", "-qm", "Shots"]);
    let (view, cx) = tabs_in(&[shop], cx);
    draw(cx);
    click("git-all-of-branch", cx);
    let count = |says: &str, cx: &mut VisualTestContext| {
        diff(&view, cx).unwrap().iter().filter(|row| *row == says).count()
    };
    let small = "New 4 \u{d7} 4";
    assert_eq!((count(small, cx), count("Not read yet", cx)), (40, 3));
    super::finding::png(shop, "07.png", 9, 4);
    look_again(&view, cx);
    assert_eq!((count(small, cx), count("New 9 \u{d7} 4", cx)), (39, 1));
    cx.simulate_keystrokes("end");
    draw(cx);
    click("whole-read-42", cx);
    look_again(&view, cx);
    assert_eq!((count(small, cx), count("Not read yet", cx)), (40, 2), "it stays");
}

/// WHEN a word is looked for in a branch with a file too large to be read by itself, THEN the bar says
/// that one was not read, until it is.
#[gpui::test]
fn the_search_says_what_it_did_not_read(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n")], cx);
    git(shop, &["checkout", "-qb", "feat"]);
    commit(shop, "a.txt", "a\nbasket\n", "Basket");
    commit(shop, "long.txt", &"basket\n".repeat(4_100), "All of them");
    let (view, cx) = tabs_in(&[shop], cx);
    draw(cx);
    click("git-all-of-branch", cx);
    cx.update(|window, _| window.record_painted_text(true));
    let says = |cx: &mut VisualTestContext| {
        draw(cx);
        let painted = |line: &gpui::PaintedText| line.text.ends_with("not read");
        cx.update(|window, _| {
            let said = window.painted_text().iter().filter(|line| painted(line));
            said.map(|line| line.text.to_string()).collect::<Vec<_>>()
        })
    };
    let found = |cx: &mut VisualTestContext| panel(&view, cx, |panel, cx| panel.diff_finds(cx));
    super::finding::look_for("basket", cx);
    assert_eq!((found(cx).unwrap().1, says(cx)), (1, vec!["1 file not read".to_owned()]));
    click("whole-read-1", cx);
    assert_eq!((found(cx).unwrap().1, says(cx)), (4_101, Vec::new()));
}
