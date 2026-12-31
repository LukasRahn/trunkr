use std::time::Duration;

use gpui::{Entity, TestAppContext};
use trunkr_core::doc_tabs::DocKind;

use super::super::earlier::tests::{all_read, lines as earlier, started, window};
use super::super::failover::tests::{Cx, Two, until};
use super::super::pulse::tests::draw;
use super::*;
use crate::picker::Picker;
use crate::workspace::OpenPicker;

/// Ctrl+K with `query` typed, once all it finds is there.
fn ask(view: &Entity<Workspace>, query: &str, cx: &mut Cx) -> Vec<String> {
    if picker(view, cx).is_none() {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_picker(&OpenPicker::default(), window, cx));
        });
    }
    let picker = picker(view, cx).expect("Ctrl+K is open");
    cx.update(|_, cx| picker.update(cx, |picker, cx| picker.type_text(query, cx)));
    all_of_it(view, cx);
    rows(view, cx).0
}

/// Until Ctrl+K has all it finds.
fn all_of_it(view: &Entity<Workspace>, cx: &mut Cx) {
    let picker = picker(view, cx).expect("Ctrl+K is open");
    // Files and conversations are read on threads of their own.
    until(cx, "what it finds", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|_, cx| !picker.read(cx).still_looks(cx))
    });
}

fn picker(view: &Entity<Workspace>, cx: &mut Cx) -> Option<Entity<Picker>> {
    cx.update(|_, cx| view.read(cx).open.picker.as_ref().map(|(picker, _)| picker.clone()))
}

fn rows(view: &Entity<Workspace>, cx: &mut Cx) -> (Vec<String>, Option<usize>) {
    let picker = picker(view, cx).expect("Ctrl+K is open");
    cx.update(|_, cx| picker.read(cx).lines())
}

/// Enter on the row that says `line`.
fn pick(view: &Entity<Workspace>, line: &str, cx: &mut Cx) {
    let rows = rows(view, cx).0;
    let at = rows.iter().position(|row| row == line);
    let at = at.unwrap_or_else(|| panic!("no {line:?}: {rows:?}"));
    let picker = picker(view, cx).unwrap();
    cx.update(|window, cx| picker.update(cx, |picker, cx| picker.enter(at, window, cx)));
    cx.run_until_parked();
    draw(cx);
}

fn write(two: &Two, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let file = two.work.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

/// The open file, and where its caret is.
fn opened(view: &Entity<Workspace>, cx: &mut Cx) -> Option<(String, usize)> {
    cx.update(|_, cx| {
        let doc = view.read(cx).files.as_ref()?.read(cx).doc_for_test();
        let doc = doc.read(cx);
        Some((doc.path()?.to_owned(), doc.caret(cx).start))
    })
}

/// WHEN a file of the checkout in front is typed in Ctrl+K THEN it stands there, and opens at the line
/// typed behind its name. The one opened last is the first a `/` lists.
#[gpui::test]
fn a_file_opens_from_ctrl_k(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    write(
        &two,
        &[
            ("src/checkout.ts", "one\ntwo\nthree\n"),
            ("src/check.css", ""),
            ("README.md", ""),
            ("node_modules/check/index.js", ""),
        ],
    );
    let rows = ask(&view, "check", cx);
    let files = rows.iter().position(|row| row == "# Files").expect("no files");
    assert_eq!(rows[files + 1..files + 3], ["check.css", "checkout.ts"]);
    assert!(!rows.contains(&"index.js".to_owned()), "{rows:?}");
    assert!(rows.contains(&"Search \u{201c}check\u{201d} in files".to_owned()), "{rows:?}");
    ask(&view, "checkout.ts:2", cx);
    pick(&view, "checkout.ts", cx);
    assert_eq!(opened(&view, cx), Some(("src/checkout.ts".into(), 4)));
    assert!(picker(&view, cx).is_none(), "it stays open over the file");
    // The one that is open is none to go back to, and still found.
    let rows = ask(&view, "/", cx);
    assert_eq!(rows[..2], ["# Files", "checkout.ts"]);
    pick(&view, "README.md", cx);
    let rows = ask(&view, "/", cx);
    assert_eq!(rows[..3], ["# Recent", "checkout.ts", "# Files"]);
    assert!(rows.contains(&"README.md".to_owned()), "{rows:?}");
    assert_eq!(ask(&view, "/readme", cx)[..2], ["# Files", "README.md"]);
}

/// The open file is one row, among the documents, and gone to from another project's tab.
#[gpui::test]
fn an_open_document_is_found_once(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    write(&two, &[("src/checkout.ts", "one\n")]);
    ask(&view, "checkout", cx);
    pick(&view, "checkout.ts", cx);
    let rows = ask(&view, "checkout.ts", cx);
    assert_eq!(rows[..2], ["# Documents", "checkout.ts"]);
    assert_eq!(rows.iter().filter(|row| *row == "checkout.ts").count(), 1, "{rows:?}");
    // From Home it is there again.
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.show_doc(DocKind::File, window, cx);
            ws.show_home(window, cx)
        })
    });
    pick(&view, "checkout.ts", cx);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.page.is_none(), "Home covers it");
        assert_eq!(ws.side.front(), Some(DocKind::File));
    });
}

/// WHEN a file stays open in one project for what is unsaved in it THEN Ctrl+K in another says where
/// it is, and finds the one that is called the same there beside it.
#[gpui::test]
fn an_open_file_of_another_project_says_so(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    write(&two, &[("total.ts", "one\n"), ("../docs/total.ts", "two\n")]);
    ask(&view, "total", cx);
    pick(&view, "total.ts", cx);
    let details = |cx: &mut Cx| {
        let places = cx.update(|_, cx| view.update(cx, |ws, cx| ws.picker_places(cx)));
        places.open.into_iter().map(|entry| entry.detail).collect::<Vec<_>>()
    };
    assert_eq!(details(cx), ["total.ts"]);
    cx.update(|window, cx| {
        let files = view.read(cx).files.clone().unwrap();
        let doc = files.read(cx).doc_for_test();
        doc.update(cx, |doc, cx| doc.type_text("more ", cx));
        view.update(cx, |ws, cx| ws.go_to_project("docs", window, cx));
    });
    draw(cx);
    // It is asked about, and stays.
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(details(cx), ["total.ts \u{b7} Shop"]);
    let rows = ask(&view, "total", cx);
    assert_eq!(rows[..4], ["# Documents", "total.ts", "# Files", "total.ts"]);
}

/// A conversation goes on as it does from its own list, and what is typed can be taken there.
#[gpui::test]
fn an_earlier_conversation_goes_on_from_ctrl_k(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let rows = ask(&view, "cart", cx);
    let of = rows.iter().position(|row| row == "# Conversations").expect("no conversations");
    assert_eq!(rows[of + 1], "Fix the cart");
    // By what was asked first too, which the row says under its title.
    assert!(ask(&view, "please", cx).contains(&"Fix the cart".to_owned()));
    ask(&view, "cart", cx);
    pick(&view, "Fix the cart", cx);
    let start = started(&two, cx);
    assert_eq!(start.cwd, two.work);
    assert!(start.lines.iter().any(|line| line.contains("--resume")), "{start:?}");
    ask(&view, "guide", cx);
    pick(&view, "Search \u{201c}guide\u{201d} in conversations", cx);
    assert!(picker(&view, cx).is_none());
    all_read(&view, cx);
    let found: Vec<String> = earlier(&view, cx).into_iter().map(|(title, _)| title).collect();
    assert_eq!(found, ["Write the guide"]);
}

/// The rows of `query` before any file was read, once `then` was done, and with all that came later;
/// each with the marked one.
fn early_and_late(
    query: &str,
    then: impl FnOnce(&mut Picker, &mut Context<Picker>),
    cx: &mut TestAppContext,
) -> [(Vec<String>, String); 2] {
    let (view, cx, two) = window(cx);
    write(&two, &[("hold.ts", "one\n"), ("src/holds.ts", "")]);
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.open_picker(&OpenPicker::default(), window, cx));
        let picker = view.read(cx).open.picker.as_ref().unwrap().0.clone();
        picker.update(cx, |picker, cx| picker.type_text(query, cx));
    });
    let up = picker(&view, cx).unwrap();
    cx.update(|_, cx| up.update(cx, then));
    let marked = |cx: &mut Cx| {
        let (rows, at) = rows(&view, cx);
        let marked = rows[at.expect("nothing is marked")].clone();
        (rows, marked)
    };
    let early = marked(cx);
    assert!(!early.0.contains(&"hold.ts".to_owned()), "{early:?}");
    all_of_it(&view, cx);
    let late = marked(cx);
    assert!(late.0.contains(&"hold.ts".to_owned()), "{late:?}");
    [early, late]
}

/// What comes late and answers better is what Enter does.
#[gpui::test]
fn the_mark_goes_to_the_best_answer_that_comes(cx: &mut TestAppContext) {
    let [early, late] = early_and_late("hold", |_, _| {}, cx);
    assert_eq!(early.1, "Shortcut hints");
    assert_eq!(late.1, "hold.ts");
}

/// It never takes the row from under the mark once the user moved it.
#[gpui::test]
fn what_comes_late_leaves_a_moved_mark_where_it_is(cx: &mut TestAppContext) {
    let [early, late] = early_and_late("hold", |picker, cx| picker.mark_next(cx), cx);
    assert_ne!(early.1, "Shortcut hints");
    assert_eq!(late.1, early.1);
}

/// The search in the files takes what was typed in Ctrl+K along.
#[gpui::test]
fn what_is_typed_goes_on_into_the_files(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    write(&two, &[("a.txt", "a hold\n")]);
    assert_eq!(
        ask(&view, "zq hold qz", cx).first().map(String::as_str),
        Some("Search \u{201c}zq hold qz\u{201d} in files")
    );
    ask(&view, "hold", cx);
    pick(&view, "Search \u{201c}hold\u{201d} in files", cx);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.open.picker.is_none());
        assert_eq!(ws.files.as_ref().unwrap().read(cx).searched_for(cx), Some("hold".to_owned()));
    });
}
