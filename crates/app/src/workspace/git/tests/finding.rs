//! Looking for a word: in a diff, and in the history, which lists only what holds it. And the
//! pictures a diff shows before and after.

use super::*;

/// Types the user's own chord for Find.
pub(super) fn look_for(word: &str, cx: &mut VisualTestContext) {
    let chord = crate::resolved_bindings(None)
        .chord(trunkr_core::keybindings::Action::Find)
        .and_then(|c| trunkr_core::keybindings::keystroke_of(c, cfg!(windows)))
        .expect("find has a chord");
    cx.simulate_keystrokes(&chord);
    draw(cx);
    cx.simulate_input(word);
    draw(cx);
}

/// WHEN Find is pressed in a diff and a word typed, THEN its matches are gone through with Enter,
/// each of them marked, and Esc closes the bar alone.
#[gpui::test]
fn a_word_is_found_in_a_diff(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a basket\nof two\n"), ("b.txt", "b\n")], cx);
    std::fs::write(PathBuf::from(shop).join("a.txt"), "a Basket\nof two baskets\n").unwrap();
    std::fs::write(PathBuf::from(shop).join("b.txt"), "a basket\n").unwrap();
    let (view, cx) = tabs_in(&[shop], cx);
    click("git-row-a.txt", cx);
    let rows = ["@Line 1", "-a basket", "-of two", "+a Basket", "+of two baskets"];
    assert_eq!(diff(&view, cx), Some(rows.map(str::to_owned).to_vec()));
    let marked = |cx: &mut VisualTestContext| panel(&view, cx, |panel, cx| panel.diff_finds(cx));
    look_for("basket", cx);
    assert_eq!(marked(cx), Some((Some("basket".into()), 3)));
    // The bar covers nothing there is to press.
    let (bar, take) = (cx.debug_bounds("doc-find"), cx.debug_bounds("diff-hunk-0"));
    assert!(bar.unwrap().bottom() <= take.unwrap().top());
    cx.simulate_keystrokes("enter");
    assert_eq!(marked(cx), Some((Some("Basket".into()), 3)));
    cx.simulate_keystrokes("shift-enter shift-enter");
    // Round to the last one. A longer word leaves less.
    assert_eq!(marked(cx), Some((Some("basket".into()), 3)));
    cx.simulate_input("s");
    // The field held the word selected no more: "s" went behind it.
    assert_eq!(marked(cx), Some((Some("baskets".into()), 1)));
    cx.simulate_keystrokes("escape");
    assert_eq!(marked(cx), None);
    assert!(diff(&view, cx).is_some(), "Esc in the field closed the diff");
    // On to the next file with the bar open: the word is looked for there.
    look_for("basket", cx);
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("alt-right");
    assert_eq!(diff(&view, cx).unwrap()[1..], ["-b", "+a basket"]);
    cx.simulate_keystrokes("escape");
    assert_eq!(diff(&view, cx), None);
}

/// WHEN the history is filtered, THEN only the commits stand there that hold every word, by their
/// subject, author, name or hash; the arrows go through these, and Esc brings the others back.
#[gpui::test]
fn the_history_is_filtered(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n")], cx);
    commit(shop, "a.txt", "2\n", "Fix the basket");
    git(shop, &["branch", "login"]);
    commit(shop, "a.txt", "3\n", "Header");
    commit(shop, "a.txt", "4\n", "Fix the header");
    let (view, cx) = tabs_in(&[shop], cx);
    change(&view, cx, |ws, window, cx| ws.git_history(&GitHistory, window, cx));
    let rows = |cx: &mut VisualTestContext| history(&view, cx).0;
    let all = ["[main] Fix the header", "Header", "[login] Fix the basket", "first"];
    assert_eq!(rows(cx), all);
    look_for("fix", cx);
    assert_eq!(rows(cx), [all[0], all[2]]);
    cx.simulate_input(" head");
    assert_eq!(rows(cx), [all[0]]);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("login");
    assert_eq!(rows(cx), [all[2]]);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input(&git(shop, &["rev-parse", "main~1"])[..7]);
    assert_eq!(rows(cx), [all[1]]);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("nothing");
    assert_eq!(rows(cx), Vec::<String>::new());
    // Enter leads into the list, the arrows through what is in it.
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("fix");
    cx.simulate_keystrokes("enter");
    let picked = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(200));
        history(&view, cx).1.map(|(said, _)| said)
    };
    assert_eq!(picked(cx).as_deref(), Some("Fix the header"));
    cx.simulate_keystrokes("down");
    assert_eq!(picked(cx).as_deref(), Some("Fix the basket"));
    // One that comes in meanwhile is sifted too.
    commit(shop, "a.txt", "5\n", "Fix the footer");
    commit(shop, "a.txt", "6\n", "Other");
    look_again(&view, cx);
    assert_eq!(rows(cx), ["Fix the footer", "Fix the header", "[login] Fix the basket"]);
    // Esc: the commit, then the filter, then out of it.
    cx.simulate_keystrokes("escape");
    assert_eq!((picked(cx), rows(cx).len()), (None, 3));
    cx.simulate_keystrokes("escape");
    assert_eq!(rows(cx).len(), 6);
    assert!(cx.debug_bounds("git-history-field").is_none());
    // Straight from the field, with the picked commit kept.
    click(of_commit("git-commit", shop, "login"), cx);
    look_for("other", cx);
    assert_eq!(rows(cx), ["[main] Other"]);
    cx.simulate_keystrokes("escape");
    assert_eq!(rows(cx).len(), 6);
    assert_eq!(picked(cx).as_deref(), Some("Fix the basket"));
}

/// WHEN nothing matches among the listed branches, THEN one press looks on all of them.
#[gpui::test]
fn a_commit_is_looked_for_on_every_branch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n")], cx);
    git(shop, &["checkout", "-qb", "far"]);
    commit(shop, "a.txt", "2\n", "Far away");
    git(shop, &["update-ref", "refs/remotes/origin/far", "HEAD"]);
    git(shop, &["checkout", "-q", "main"]);
    git(shop, &["branch", "-qD", "far"]);
    let (view, cx) = tabs_in(&[shop], cx);
    change(&view, cx, |ws, window, cx| ws.git_history(&GitHistory, window, cx));
    let rows = |cx: &mut VisualTestContext| history(&view, cx).0;
    look_for("away", cx);
    assert_eq!(rows(cx), Vec::<String>::new());
    click("button:git-history-everywhere", cx);
    look_again(&view, cx);
    let found = rows(cx);
    assert!(found.len() == 1 && found[0].ends_with("Far away"), "{found:?}");
    assert!(cx.debug_bounds("button:git-history-everywhere").is_none());
}

pub(super) fn png(folder: &str, name: &str, width: u32, height: u32) {
    let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 60, 60, 255]));
    pixels.save(PathBuf::from(folder).join(name)).unwrap();
}

/// WHEN a picture was changed, THEN its diff shows it before and after; a new one and a deleted one
/// stand alone, and one that is no picture inside says so.
#[gpui::test]
fn a_picture_shows_before_and_after(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    make(shop);
    for (name, width) in [("a.png", 40), ("b.png", 20)] {
        png(shop, name, width, 30);
    }
    real_repository(shop, &[("c.png", "a\0b")], cx);
    png(shop, "a.png", 80, 60);
    std::fs::remove_file(PathBuf::from(shop).join("b.png")).unwrap();
    std::fs::write(PathBuf::from(shop).join("c.png"), "a\0c").unwrap();
    png(shop, "d.png", 10, 10);
    let (view, cx) = tabs_in(&[shop], cx);
    click("git-row-a.png", cx);
    let shown = |cx: &mut VisualTestContext| {
        let says = diff(&view, cx).unwrap();
        let drawn = ["diff-picture-before", "diff-picture-after"];
        (says, drawn.map(|side| cx.debug_bounds(side).is_some()))
    };
    let one = |says: &str| vec![says.to_owned()];
    let both = vec!["Before 40 \u{d7} 30".to_owned(), "After 80 \u{d7} 60".to_owned()];
    assert_eq!(shown(cx), (both, [true, true]));
    // Nearer: both by the same measure.
    cx.simulate_keystrokes("+");
    assert!(panel(&view, cx, |panel, cx| panel.diff_is_near(cx)));
    cx.simulate_keystrokes("0");
    assert!(!panel(&view, cx, |panel, cx| panel.diff_is_near(cx)));
    // Drawn anew by an agent.
    png(shop, "a.png", 50, 60);
    look_again(&view, cx);
    assert_eq!(shown(cx).0[1], "After 50 \u{d7} 60");
    cx.simulate_keystrokes("alt-right");
    assert_eq!(shown(cx), (one("Deleted 20 \u{d7} 30"), [true, false]));
    cx.simulate_keystrokes("alt-right");
    assert_eq!(shown(cx), (one("Binary file"), [false, false]));
    cx.simulate_keystrokes("alt-right");
    assert_eq!(shown(cx), (one("New 10 \u{d7} 10"), [false, true]));
}
